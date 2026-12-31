use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::slice;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use eternal_wire::h264::{
    contains_nal_type, describe_extradata_format, hex_prefix, is_amf_encoder,
    normalize_h264_payload_with_info, parameter_sets_from_extradata, H264BitstreamState,
};

use crate::capture::{FrameSlot, RawFrame, Taken};
use crate::control::SharedControl;
use crate::gpu::{GpuInfo, GpuVendor};
use crate::supervisor::Publisher;

pub(crate) mod amf;
pub mod input;
use input::{select_input, EncoderInput};
mod keeping_up;
use keeping_up::{SleepingCard, WideScreen};
mod nvenc;
mod recovery;
#[cfg(target_os = "linux")]
mod vaapi;
#[cfg(target_os = "macos")]
pub mod videotoolbox;
#[cfg(target_os = "macos")]
mod vimage;

const CHANNEL_CAPACITY: usize = 4;
const IDLE_TEARDOWN_DELAY: Duration = Duration::from_secs(5);
const AMF_CAPTURE_PACKET_LIMIT: u64 = 120;
const AMF_IDR_WARNING_PACKET: u64 = 60;
const AMF_FORCED_INTRA_PERIOD: u64 = 30;

/// The size a capture of `width`x`height` streams at. 4:2:0 needs even
/// dimensions, which libx264 enforces and hardware encoders may too, so a
/// screen such as 1680x945 encodes without its odd last row (or column):
/// cropped, not scaled, so every other pixel stays exact. Input still maps
/// onto the whole capture (see [`crate::input::norm_to_output_pixel`]), so
/// the cropped row stays reachable at the picture's edge.
pub fn encoded_size(width: u32, height: u32) -> (u32, u32) {
    (width & !1, height & !1)
}

/// Encoded H.264 NAL unit ready for transport.
#[derive(Debug, Clone)]
pub struct NALUnit {
    pub data: Vec<u8>,
    pub sequence: u64,
    pub timestamp: Instant,
    pub encode_duration_us: u128,
    pub is_keyframe: bool,
    /// The screen's size, when it is HEVC because the graphics card can't
    /// encode that size as H.264.
    pub large_hevc: Option<(u32, u32)>,
}

/// Runs the H.264 encode loop on the CURRENT thread until the capture slot
/// closes or stop is requested. The supervisor spawns and monitors this.
pub fn run_encode_stage(
    frames: FrameSlot,
    tx: mpsc::Sender<NALUnit>,
    shared: SharedControl,
    gpu: GpuInfo,
    generation: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(target_os = "macos")]
    crate::capture::timing::set_stream_qos();
    #[cfg(target_os = "macos")]
    if videotoolbox::is_selected(
        shared.encoder_override.lock().clone().as_deref(),
        &gpu.encoder_name,
    ) {
        return videotoolbox::run_encode_loop(frames, tx, shared, &gpu, generation)
            .inspect_err(|e| error!(error = %e, "Encode loop exited with error"));
    }
    let resets = LAUNCH_FAILURES.lock().resets;
    let opens_for = shared.clone();
    let result = run_encode_loop(
        frames,
        tx,
        shared,
        gpu,
        generation,
        |name, width, height, bitrate, fps, input, how, progress| {
            open_session(
                Publisher::new(&opens_for, generation),
                (&LAUNCH_FAILURES, resets),
                name,
                width,
                height,
                bitrate,
                fps,
                input,
                how,
                progress,
            )
        },
    );
    if let Err(ref e) = result {
        error!(error = %e, "Encode loop exited with error");
    }
    result
}

/// The encoder a pipeline starts with, its display name, and whether the
/// override chose it: the override when FFmpeg has it (`available`),
/// otherwise detection's choice.
fn applied_encoder(
    override_name: Option<String>,
    gpu: &GpuInfo,
    available: impl Fn(&str) -> bool,
) -> (String, String, bool) {
    match override_name {
        Some(name) if available(&name) => {
            let display = codec_display_name_for(&name).to_string();
            if display == name {
                warn!(encoder = %name, "Unknown encoder override label");
            }
            info!(encoder = %name, "Encoder override honoured");
            (name, display, true)
        }
        Some(name) => {
            warn!(
                encoder = %name,
                "Encoder override not available in FFmpeg — falling back to auto-detected encoder"
            );
            (
                gpu.encoder_name.clone(),
                gpu.codec_display_name.clone(),
                false,
            )
        }
        None => (
            gpu.encoder_name.clone(),
            gpu.codec_display_name.clone(),
            false,
        ),
    }
}

/// Capacity of the encoded-output channel (lossless: encoded frames are never
/// dropped — a lost P-frame corrupts until the next IDR).
pub const NAL_CHANNEL_CAPACITY: usize = CHANNEL_CAPACITY;

type OpenSessionResult = Result<EncoderState, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(test)]
pub(crate) use tests::run_delayed_fallback;

fn run_encode_loop(
    frames: FrameSlot,
    tx: mpsc::Sender<NALUnit>,
    shared: SharedControl,
    gpu: GpuInfo,
    generation: u64,
    mut open: impl FnMut(
        &str,
        u32,
        u32,
        u32,
        u32,
        &mut EncoderInput,
        Opening,
        &mut dyn FnMut(),
    ) -> OpenSessionResult,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // FFmpeg's encoders run at the target rate, so none is published.
    #[cfg(target_os = "macos")]
    shared.active_fps.store(0, Ordering::SeqCst);
    // Apply GUI encoder override at pipeline start. The override is consulted only here;
    // mid-stream changes don't take effect until the user requests a Restart.
    let (mut encoder_name, codec_display_name, overridden) =
        applied_encoder(shared.encoder_override.lock().clone(), &gpu, |name| {
            ffmpeg_next::encoder::find_by_name(name).is_some()
        });

    if ffmpeg_next::encoder::find_by_name(&encoder_name).is_none() {
        return Err(format!("{} codec not found in FFmpeg", encoder_name).into());
    }
    info!(encoder = %encoder_name, "Found encoder codec");
    // The processor encodes only because startup's GPU detection did not
    // return in time, and no override chose the encoder.
    let detection_stalled = gpu.detection_stalled && shared.encoder_override.lock().is_none();
    let publisher = Publisher::new(&shared, generation);
    note_encoder_starting(
        publisher,
        &encoder_name,
        &codec_display_name,
        overridden,
        detection_stalled,
    );
    if !detection_stalled {
        publisher.publish(|_| shared.sharp_text.encoder_chosen(&encoder_name));
    }
    // The processor stands in for a graphics card, unless it was the choice.
    // For a screen too large for the card that is no problem to report: no
    // driver update helps, except for a driver known to be too old.
    let software_chosen = is_software_encoder(&encoder_name) && !detection_stalled;
    let note_opened = |opened: &str, fps: u32, too_large: bool| {
        let on_processor = if !is_software_encoder(opened) || software_chosen {
            None
        } else if too_large && publisher.stats.lock().nvidia_driver_notice.is_none() {
            Some(OnProcessor::ForTheSize)
        } else {
            Some(OnProcessor::StandsIn)
        };
        note_encoder_opened(publisher, opened, fps, &gpu, on_processor)
    };
    // Failed opens count for the launch until Restart forgets them.
    let resets = LAUNCH_FAILURES.lock().resets;

    let mut encoder_state: Option<EncoderState> = None;
    // Automatic's BGRA can give way to YUV420 for the rest of the pipeline
    // (see `open_at_input`).
    let mut input_mode = *shared.encoder_input.lock();
    let mut frames_since_last_idr: u64 = 0;
    let test_idr_period = std::env::var("ETERNAL_FORCE_IDR_PERIOD")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&period| period > 0);
    let direct3d_fault = nvenc::fault_after();
    // Bounded retries for the AMF startup case where a keyframe is emitted before any SPS/PPS are
    // available (empty extradata + no inline parameter sets). We nudge another IDR a few times so
    // a subsequent keyframe carrying inline parameter sets can recover, instead of leaving the
    // iPad unable to build a format description.
    let mut amf_startup_idr_retries: u8 = 0;
    // Suppresses reopen retry storms: the encoder, bitrate and frame rate
    // of a reopen that failed are not tried again until one of them changes,
    // or the codec negotiation does (see `forget_failed_reopen`).
    let mut failed_reopen: Option<(String, u32, u32)> = None;
    let mut negotiated: Option<(bool, Option<u32>)> = None;
    // Except when the client cannot decode what streams: then the reopen is
    // tried again with backoff.
    let mut undecodable_retry = UndecodableRetry::default();
    // HEVC gating memory: warn only once when no HEVC sibling exists, and
    // don't retry an HEVC open that failed until the preference or the
    // session changes (hevc_wanted going false resets it).
    let mut hevc_unavailable_warned = false;
    let mut hevc_open_failed = false;
    let mut last_size = (0, 0);
    let mut sleeping_card = SleepingCard::new();
    let mut wide_screen = WideScreen::new();
    let mut stall_recovery = StallRecovery::default();
    let mut card = recovery::CardRecovery::default();
    // An open in the lane going on in the background while libx264 streams.
    let mut background: Option<Behind> = None;
    // When a picture is due while no session is open: FIRST_PICTURE_WAIT
    // after the first try of an encoder.
    let mut first_picture_by: Option<Instant> = None;
    let mut last_keyframe_reopen: Option<Instant> = None;
    let mut pending_keyframe = false;
    let mut bitrate_pacer = BitratePacer::default();

    // Guarantee the very first frame of every pipeline is an IDR for all encoders, so the
    // iPad never sits in `waitingForSyncSample` after a connect or pipeline restart.
    shared.force_next_idr.store(true, Ordering::SeqCst);

    // Test-harness fault injection: die after N encoded frames so the E2E can
    // prove the supervisor's auto-restart. Consumed once (self-clearing) so
    // the restarted generation streams normally.
    let fault_after: Option<u64> = std::env::var("ETERNAL_FAULT_ENCODER_AFTER")
        .ok()
        .and_then(|v| v.trim().parse().ok());

    // While an encoder opens under its time limit, the limit decides, not
    // the watchdog.
    let mut opening = || {
        if crate::supervisor::generation_is_current(generation) {
            crate::capture::heartbeat(&shared.hb_encode_frame_ms);
        }
    };

    let mut owed_keyframe: Option<OwedKeyframe> = None;
    let mut cadence = CaptureCadence::default();
    let mut idle_since: Option<Instant> = None;
    // Hand a retained frame to the next encoder if opening or submission
    // fails. On a still desktop another could be most of a second away.
    let mut kept_frame: Option<RawFrame> = None;
    loop {
        let (raw_frame, given_again) = match owed_keyframe.as_mut() {
            _ if kept_frame.is_some() => (kept_frame.take().expect("just checked"), true),
            None if encoder_state.is_none() && background.is_none() => match frames.blocking_take()
            {
                Some(frame) => {
                    idle_since = None;
                    (frame, false)
                }
                None => break,
            },
            None => match frames.take_within(Duration::from_millis(500), &mut None) {
                Taken::Frame(frame) => {
                    if shared.client_connected() {
                        idle_since = None;
                    } else if idle_since.get_or_insert_with(Instant::now).elapsed()
                        >= IDLE_TEARDOWN_DELAY
                    {
                        encoder_state = None;
                        background = None;
                        first_picture_by = None;
                        card.discard_trial();
                        pending_keyframe = false;
                        idle_since = None;
                        shared.force_next_idr.store(true, Ordering::SeqCst);
                        info!("Released idle encoder session (no client connected)");
                        continue;
                    }
                    (frame, false)
                }
                Taken::Closed => break,
                Taken::Nothing => {
                    if !shared.running.load(Ordering::SeqCst)
                        || !crate::supervisor::generation_is_current(generation)
                    {
                        info!("Encoder loop stopping (stop requested or generation superseded)");
                        break;
                    }
                    if shared.client_connected() {
                        idle_since = None;
                    } else if idle_since.get_or_insert_with(Instant::now).elapsed()
                        >= IDLE_TEARDOWN_DELAY
                    {
                        encoder_state = None;
                        background = None;
                        first_picture_by = None;
                        card.discard_trial();
                        pending_keyframe = false;
                        idle_since = None;
                        shared.force_next_idr.store(true, Ordering::SeqCst);
                        info!("Released idle encoder session (no client connected)");
                    }
                    continue;
                }
            },
            Some(owed) => match owed.next(&frames) {
                Next::Frame(frame) => (frame, false),
                Next::Again(frame) => {
                    publisher.publish(|stats| stats.keyframe_resubmits += 1);
                    (frame, true)
                }
                Next::Closed => break,
                Next::GaveUp => {
                    info!(
                        given = owed.given,
                        "The encoder still holds the session's first keyframe; waiting for the next capture"
                    );
                    owed_keyframe = None;
                    continue;
                }
            },
        };
        if !given_again {
            cadence.captured(raw_frame.timestamp, raw_frame.cached);
        }
        if !shared.running.load(Ordering::SeqCst)
            || !crate::supervisor::generation_is_current(generation)
        {
            info!("Encoder loop stopping (stop requested or generation superseded)");
            break;
        }

        if let Some(after) = fault_after {
            if raw_frame.frame_number >= after {
                std::env::remove_var("ETERNAL_FAULT_ENCODER_AFTER");
                return Err("injected encoder fault (ETERNAL_FAULT_ENCODER_AFTER)".into());
            }
        }

        // ScreenCaptureKit frames carry only their pixel buffer, which the
        // direct VideoToolbox encoder takes as is. This path takes BGRA.
        #[cfg(target_os = "macos")]
        let raw_frame = match raw_frame.surface.as_ref() {
            Some(surface) if raw_frame.data.is_empty() => match surface.to_bgra() {
                Ok(bgra) => crate::capture::RawFrame {
                    data: std::sync::Arc::new(bgra),
                    surface: None,
                    ..raw_frame
                },
                Err(error) => {
                    warn!(frame = raw_frame.frame_number, %error, "Skipping a capture frame the encoder cannot read");
                    continue;
                }
            },
            _ => raw_frame,
        };

        if raw_frame.data.is_empty() {
            warn!(
                frame = raw_frame.frame_number,
                "Skipping frame with empty data"
            );
            continue;
        }

        let desired_bitrate = shared.abr_current_bps.load(Ordering::SeqCst).max(500_000);
        let offered_fps = shared.effective_fps();
        let planned_fps = {
            let mut picture = shared.picture.lock();
            if !given_again && !raw_frame.cached {
                let (at, sharp) = (raw_frame.timestamp, &shared.sharp_text);
                picture.picture_came_or(at, offered_fps, sharp.shown_so_far(), |few| {
                    sharp.gives_way(few, offered_fps, shared.planned_fps(), at)
                });
            }
            picture.planned_fps(offered_fps)
        };

        // HEVC negotiation, re-checked every frame so a settings toggle or a
        // new session takes effect at the next frame boundary: the user's
        // preference, or a screen the card can't encode as H.264, AND the
        // connected client's advertised decode capability.
        let size = (raw_frame.width, raw_frame.height);
        let too_large = too_large_for_h264(&encoder_name, size);
        let (client_hevc, session_id) = {
            let session = shared.session.lock();
            let refused = too_large && session.large_hevc_refused(size);
            (
                session.client_supports_hevc() && !refused,
                session.session_id(),
            )
        };
        // A card can refuse a tall screen as HEVC and take the same one wide.
        let resized = std::mem::replace(&mut last_size, size) != size;
        if resized {
            wide_screen = WideScreen::new();
        }
        let hevc_wanted = wants_hevc(
            too_large,
            shared.hevc_enabled.load(Ordering::SeqCst),
            session_id.map(|_| client_hevc),
        ) && !(too_large && wide_screen.on_processor());
        if !hevc_wanted || (too_large && resized) {
            hevc_open_failed = false;
        }
        let preferred = preferred_encoder(
            &encoder_name,
            hevc_wanted,
            hevc_open_failed,
            &mut hevc_unavailable_warned,
        );
        let preferred = if too_large && !is_hevc_encoder(&preferred) {
            "libx264".to_string()
        } else {
            preferred
        };
        // Nothing at the new size goes to the old buffers. Keeping NVENC
        // alive through the next open saves the driver a cold start.
        let mut prior_nvenc = None;
        if encoder_state
            .as_ref()
            .is_some_and(|state| !state.accepts_frame(size.0, size.1))
        {
            info!(
                width = size.0,
                height = size.1,
                "Opening the encoder at the new capture size"
            );
            prior_nvenc = encoder_state
                .take()
                .filter(|state| state.opened_encoder.ends_with("_nvenc"));
            background = None;
            stall_recovery.trying = false;
            failed_reopen = None;
            owed_keyframe = None;
            pending_keyframe = true;
        }
        // An HEVC open going on in the background is of no use once this
        // frame wants H.264: the stream goes on, and reopens from there.
        if !card.waiting() && drop_obsolete_background(&mut background, &preferred) {
            stall_recovery.trying = false;
        }
        // No open given up on, or going on in the background, still holds
        // FFmpeg's lock. Until then, an open in that lane would only be
        // refused.
        let lane_clear = crate::stall::abandoned(crate::stall::Call::EncoderOpen) == 0;
        let now = Instant::now();
        let desired_encoder = if card.due(
            now,
            &preferred,
            encoder_state.is_some(),
            &mut background,
            lane_clear,
        ) {
            stall_recovery.encoder_for_frame(&preferred, now, lane_clear)
        } else {
            "libx264".into()
        };
        // While an encoder opens in the background, libx264 streams on.
        let desired_encoder = match (&background, &encoder_state) {
            (Some(_), Some(state)) => state.opened_encoder.clone(),
            _ => desired_encoder,
        };
        // What to ask of the open session, or of one that opens now: a
        // session that carries fewer pictures opens for the most.
        let session_fps = encoder_state
            .as_ref()
            .filter(|state| state.opened_encoder == desired_encoder)
            .map_or_else(|| shared.most_fps(), |state| state.opened_fps);
        let ask = Ask::of(
            &desired_encoder,
            session_fps,
            desired_bitrate,
            (offered_fps, planned_fps),
            refused_this_launch,
        );
        let (desired_bitrate, target_fps) = (ask.bitrate, ask.fps);
        forget_failed_reopen(
            &mut failed_reopen,
            &mut negotiated,
            (hevc_wanted, session_id),
            &desired_encoder,
        );
        let undecodable = session_id.is_some()
            && !client_hevc
            && encoder_state
                .as_ref()
                .is_some_and(|state| is_hevc_encoder(&state.opened_encoder));
        undecodable_retry.frame(undecodable, &mut failed_reopen, Instant::now());

        if let Some(state) = encoder_state.as_mut() {
            if state.update_bitrate_without_reopening(&desired_encoder, ask) {
                failed_reopen = None;
            }
        }
        // A bitrate decrease alone reopens at the pacer's pace; anything else
        // that reopens takes the newest target with it.
        let wanted_bitrate = encoder_state.as_ref().map_or(desired_bitrate, |state| {
            bitrate_pacer.wanted(
                (
                    &state.opened_encoder,
                    state.opened_bitrate,
                    state.opened_fps,
                ),
                (&desired_encoder, desired_bitrate, target_fps),
                Instant::now(),
            )
        });

        // Latch requests before deciding whether to reopen. Requests received
        // during the rate limit must survive until AMF can emit an IDR.
        pending_keyframe |= shared.force_next_idr.swap(false, Ordering::SeqCst);
        let keyframe_reopen = pending_keyframe
            && encoder_state.as_ref().is_some_and(|state| {
                reopen_for_keyframe(
                    &state.opened_encoder,
                    state.frames_submitted,
                    last_keyframe_reopen.map(|at| at.elapsed()),
                )
            });

        let mut ready_packet = false;
        if encoder_state.is_none() {
            let picture_by =
                *first_picture_by.get_or_insert_with(|| Instant::now() + FIRST_PICTURE_WAIT);
            let open_at_size = |how| {
                let saved = input_mode;
                let opened = open(
                    &desired_encoder,
                    raw_frame.width,
                    raw_frame.height,
                    desired_bitrate,
                    target_fps,
                    &mut input_mode,
                    how,
                    &mut opening,
                );
                // Refused only because the previous session still holds its
                // place on the card. That says nothing about the input.
                if matches!(how, Opening::Replacing(_)) && opened.is_err() {
                    input_mode = saved;
                }
                opened
            };
            match nvenc::at_new_size(prior_nvenc, &desired_encoder, picture_by, open_at_size) {
                Ok(state) => {
                    encoder_state = Some(state);
                    first_picture_by = None;
                    bitrate_pacer.opened(Instant::now());
                    stall_recovery.opened(&desired_encoder, &preferred);
                    if !note_opened(&desired_encoder, target_fps, too_large && !card.waiting()) {
                        return Ok(());
                    }
                }
                // No picture yet, and the iPad would give up waiting for
                // it: libx264 streams while the open goes on.
                Err(e) if is_still_opening(e.as_ref()) => {
                    let pending = take_still_opening(e.as_ref()).expect("the open going on");
                    warn!(
                        encoder = %desired_encoder,
                        waited_ms = pending.pending.running_for().as_millis() as u64,
                        "The encoder has not opened yet; streaming on libx264 while it opens in the background"
                    );
                    let state = open(
                        "libx264",
                        raw_frame.width,
                        raw_frame.height,
                        desired_bitrate,
                        target_fps,
                        &mut input_mode,
                        Opening::First,
                        &mut opening,
                    )?;
                    stall_recovery.outwaited(&desired_encoder, "libx264", Instant::now());
                    background = Some(Behind::first(pending, desired_bitrate));
                    encoder_state = Some(state);
                    first_picture_by = None;
                    bitrate_pacer.opened(Instant::now());
                    if !note_opened("libx264", target_fps, too_large) {
                        return Ok(());
                    }
                }
                Err(e) if is_hevc_encoder(&desired_encoder) => {
                    warn!(
                        encoder = %desired_encoder,
                        error = %e,
                        "HEVC encoder failed to open — staying on H.264"
                    );
                    // After a stall HEVC is tried again later.
                    let stalled = is_open_stall(e.as_ref());
                    // An explicit HEVC encoder has no H.264 choice under
                    // it. Retrying it here would keep this frame forever.
                    if is_hevc_encoder(&encoder_name) {
                        encoder_name = "libx264".into();
                    }
                    let using = if too_large { "libx264" } else { &encoder_name };
                    if !stall_recovery.failed(stalled, &preferred, using, Instant::now()) {
                        hevc_open_failed = true;
                    }
                    kept_frame = Some(raw_frame);
                    continue;
                }
                Err(e) if desired_encoder != "libx264" => {
                    warn!(
                        encoder = %desired_encoder,
                        error = %e,
                        "Preferred encoder failed to open; trying remaining encoders"
                    );
                    let stalled = is_open_stall(e.as_ref());
                    let mut still_opening = None;
                    let (name, state) = open_remaining_encoders(
                        (&desired_encoder, &e.to_string()),
                        #[cfg(target_os = "linux")]
                        crate::gpu::linux::va_vendor(),
                        #[cfg(not(target_os = "linux"))]
                        None,
                        crate::gpu::vendors_present,
                        |name| {
                            let opened = open(
                                name,
                                raw_frame.width,
                                raw_frame.height,
                                desired_bitrate,
                                target_fps,
                                &mut input_mode,
                                first_open(name, picture_by),
                                &mut opening,
                            );
                            if let Err(error) = &opened {
                                if let Some(open) = take_still_opening(error.as_ref()) {
                                    still_opening = Some(open);
                                }
                            }
                            opened
                        },
                    )?;
                    if let Some(open) = still_opening {
                        // The preferred encoder failed for a reason of its
                        // own (a stalled one leaves no lane for another),
                        // and libx264 streams while the next one opens.
                        warn!(
                            encoder = open.encoder(),
                            waited_ms = open.pending.running_for().as_millis() as u64,
                            "The encoder has not opened yet; streaming on libx264 while it opens in the background"
                        );
                        encoder_name = open.encoder().to_string();
                        stall_recovery.opened(name, &preferred);
                        stall_recovery.outwaited(open.encoder(), name, Instant::now());
                        background = Some(Behind::first(open, desired_bitrate));
                    } else {
                        // After a stall the preferred encoder stays preferred,
                        // to be tried again; a real error leaves it for good.
                        if !stall_recovery.failed(stalled, &preferred, name, Instant::now()) {
                            encoder_name = name.to_string();
                        }
                        stall_recovery.opened(name, &preferred);
                    }
                    encoder_state = Some(state);
                    first_picture_by = None;
                    bitrate_pacer.opened(Instant::now());
                    if !note_opened(name, target_fps, too_large) {
                        return Ok(());
                    }
                }
                Err(e) => return Err(e),
            }
        } else {
            // A reopen this frame: the open that went on in the background,
            // once it returned, or a new one.
            let reopened = if let Some(result) = background.as_mut().and_then(|behind| {
                behind.open.poll(publisher, &mut input_mode, |args| {
                    EncoderState::new(
                        publisher,
                        &args.encoder_name,
                        args.size.0,
                        args.size.1,
                        args.bitrate_bps,
                        args.target_fps,
                        &mut EncoderInput::Yuv420,
                        Opening::Behind,
                        &mut || {},
                    )
                })
            }) {
                let behind = background.take().expect("it was just polled");
                // A failed trial is local to this pipeline. Remembering it
                // for the whole launch would prevent the next attempt.
                if let (Err(error), false) = (&result, card.waiting()) {
                    note_open_failure(
                        publisher,
                        (&LAUNCH_FAILURES, resets),
                        behind.open.encoder(),
                        behind.open.args.size,
                        behind.open.args.target_fps,
                        error.as_ref(),
                        crate::gpu::vendors_present,
                    );
                }
                Some((result, behind.reopen))
            } else if background.is_none()
                && encoder_state.as_ref().is_some_and(|state| {
                    reopen_needed(
                        (
                            &state.opened_encoder,
                            state.opened_bitrate,
                            state.opened_fps,
                        ),
                        (&desired_encoder, wanted_bitrate, target_fps),
                        keyframe_reopen,
                        failed_reopen.as_ref(),
                        lane_clear,
                    )
                })
            {
                // A change of bitrate, frame rate or codec, or a keyframe
                // AMF owes, can need a new session. It starts with an IDR
                // on the same stream epoch.
                // So does a try of the preferred encoder after a stalled open.
                // Every reopen takes the newest bitrate target, paced or not.
                if keyframe_reopen {
                    last_keyframe_reopen = Some(Instant::now());
                }
                let (previous, current_encoder, reason) = encoder_state
                    .as_ref()
                    .map(|s| {
                        let reason = reopen_reason(
                            (&s.opened_encoder, s.opened_fps),
                            (&desired_encoder, target_fps),
                            keyframe_reopen,
                            stall_recovery
                                .owed
                                .as_ref()
                                .is_some_and(|owed| owed.preferred == desired_encoder),
                        );
                        (s.opened_bitrate, s.opened_encoder.clone(), reason)
                    })
                    .unwrap_or_default();
                stall_recovery.starting(&desired_encoder);
                card.starting(&desired_encoder);
                let how = if opens_behind(&current_encoder, &desired_encoder) {
                    Opening::Behind
                } else {
                    Opening::Reopen
                };
                let reopen = Reopening {
                    encoder: desired_encoder.clone(),
                    from: previous,
                    current: current_encoder,
                    reason,
                    keyframe: keyframe_reopen,
                    bitrate: desired_bitrate,
                    fps: target_fps,
                    first: false,
                    in_background: false,
                };
                match open(
                    &desired_encoder,
                    raw_frame.width,
                    raw_frame.height,
                    desired_bitrate,
                    target_fps,
                    &mut input_mode,
                    how,
                    &mut opening,
                ) {
                    Err(e) if is_still_opening(e.as_ref()) => {
                        let open = take_still_opening(e.as_ref()).expect("the open going on");
                        info!(
                            from = %reopen.current,
                            encoder = %desired_encoder,
                            reason,
                            "Opening the encoder in the background; the stream goes on meanwhile"
                        );
                        background = Some(Behind {
                            open,
                            reopen: Reopening {
                                in_background: true,
                                ..reopen
                            },
                        });
                        None
                    }
                    result => Some((result, reopen)),
                }
            } else {
                None
            };
            let reopened = if card.waiting() {
                let checked = card.picture(reopened, &raw_frame, Instant::now());
                ready_packet = !card.waiting();
                checked
            } else {
                reopened
            };
            match reopened {
                None => {}
                Some((Ok(state), reopen)) => {
                    info!(
                        from = reopen.from,
                        to = state.opened_bitrate,
                        encoder = %reopen.encoder,
                        width = state.frame.width(),
                        height = state.frame.height(),
                        keyframe = reopen.keyframe,
                        reason = reopen.reason,
                        in_background = reopen.in_background,
                        "Reopened encoder session"
                    );
                    let opened_fps = state.opened_fps;
                    encoder_state = Some(state);
                    bitrate_pacer.opened(Instant::now());
                    failed_reopen = None;
                    pending_keyframe = !ready_packet;
                    stall_recovery.opened(&reopen.encoder, &preferred);
                    if !note_opened(&reopen.encoder, opened_fps, too_large) {
                        return Ok(());
                    }
                }
                // The pipeline's first open, which went on in the background.
                Some((Err(e), reopen)) if reopen.first => {
                    if is_open_stall(e.as_ref()) {
                        // Tried again once the lane is clear, as after any
                        // stalled open (see `StallRecovery::outwaited`).
                        warn!(
                            error = %e,
                            encoder = %reopen.encoder,
                            "The encoder did not open in the background; streaming on libx264 until it is tried again"
                        );
                    } else {
                        warn!(
                            error = %e,
                            encoder = %reopen.encoder,
                            "The encoder failed to open in the background; staying on libx264 for this pipeline"
                        );
                        stall_recovery.owed = None;
                        if is_hevc_encoder(&reopen.encoder) {
                            hevc_open_failed = true;
                        } else {
                            encoder_name = "libx264".to_string();
                        }
                    }
                }
                Some((Err(e), reopen)) => {
                    let stalled = is_open_stall(e.as_ref());
                    if stalled {
                        warn!(
                            error = %e,
                            encoder = %reopen.encoder,
                            "Encoder reopen stalled — keeping the current session"
                        );
                    } else if is_hevc_encoder(&reopen.encoder) {
                        warn!(
                            error = %e,
                            encoder = %reopen.encoder,
                            "HEVC reopen failed — keeping the current session"
                        );
                    } else {
                        warn!(
                            error = %e,
                            bitrate = reopen.bitrate,
                            "Encoder reopen failed — keeping the current session"
                        );
                    }
                    // A stall is tried again once the lane is clear, while
                    // tries are left.
                    if !stall_recovery.failed(stalled, &preferred, &reopen.current, Instant::now())
                    {
                        give_up_reopen(
                            &reopen.encoder,
                            &reopen.current,
                            stall_recovery.owed.is_some(),
                            &mut encoder_name,
                            &mut hevc_open_failed,
                        );
                        failed_reopen = Some((reopen.encoder.clone(), reopen.bitrate, reopen.fps));
                    }
                }
            }
        }

        let encoder = encoder_state
            .as_mut()
            .expect("Encoder state must be initialized");
        encoder.size_buffer(ask);
        // What the pictures that come share, however the session counts it.
        let current_bitrate = if encoder.opened_fps == target_fps {
            scaled(encoder.opened_bitrate, planned_fps, target_fps)
        } else {
            encoder.opened_bitrate
        };
        let opened_is_hevc = is_hevc_encoder(&encoder.opened_encoder);
        let reopens_for_bitrate =
            !takes_bitrate_in_place(&encoder.opened_encoder, refused_this_launch);
        let follows = follows_fewer_pictures(&encoder.opened_encoder, refused_this_launch);

        let convert_start = Instant::now();
        if !ready_packet {
            encoder.convert(&raw_frame.data, (raw_frame.width * 4) as usize)?;
        }
        // The picture is kept only while a session's first keyframe may stay
        // inside the encoder, to be given to it again.
        let picture = (holds_last_frame(&encoder.opened_encoder)
            && (encoder.frames_submitted == 0 || owed_keyframe.is_some()))
        .then(|| raw_frame.clone());
        // Conversion finished synchronously. Recycle capture's buffer before
        // the codec or sender can block, including on the direct macOS path.
        drop(raw_frame.data);
        let converted = convert_start.elapsed();
        // A reopen can wait on the driver until this pipeline is over.
        let live = publisher.publish(|stats| {
            stats.record_convert(convert_start.elapsed().as_micros());
            // On Linux the first full-size conversion can be much slower
            // than later ones. Give the initial codec submission its own
            // watchdog interval. From then on only encoded output counts.
            #[cfg(target_os = "linux")]
            if shared.linux.is_some() && encoder.frames_submitted == 0 {
                crate::capture::heartbeat(&shared.hb_encode_frame_ms);
            }
            shared
                .encoder_reopens_for_bitrate
                .store(reopens_for_bitrate, Ordering::Relaxed);
            shared.picture.lock().encoder_follows(follows);
        });
        if live.is_none() {
            info!("Encoder loop stopping (stop requested or generation superseded)");
            break;
        }
        let pts = if ready_packet {
            // The trial already submitted this capture and got its first IDR.
            frames_since_last_idr = 0;
            encoder.last_pts
        } else {
            let pts = encoder.next_pts(raw_frame.timestamp, raw_frame.frame_number);
            encoder.frame.set_pts(Some(pts));
            let force_idr = take_keyframe_request(
                &mut pending_keyframe,
                &encoder.opened_encoder,
                encoder.frames_submitted,
            ) || test_idr_period
                .is_some_and(|period| raw_frame.frame_number.is_multiple_of(period));
            prepare_frame_for_encode(
                &mut encoder.frame,
                raw_frame.frame_number,
                &encoder.opened_encoder,
                &mut frames_since_last_idr,
                force_idr,
            );
            pts
        };

        let encode_start = Instant::now();
        // A bitrate Quick Sync took in place applies with this frame: an
        // error now is its refusal.
        let qsv_change = encoder
            .bitrate_change
            .is_some_and(|change| change.live == LiveBitrate::QsvReset);
        // NVENC reconfigures for a new bitrate while it takes this frame,
        // and says so only in its verbose lines.
        let nvenc_watch = encoder
            .bitrate_change
            .is_some_and(|change| change.live == LiveBitrate::NvencReconfig)
            .then(crate::diagnostics::FfmpegWatch::start);
        let by_card = is_hardware_encoder(&encoder.opened_encoder);
        let mut session_error: Option<String> = None;
        // An error of a session on Direct3D: the next one opens on CUDA.
        let on_direct3d =
            encoder.opened_encoder.ends_with("_nvenc") && nvenc::on_direct3d(&encoder.encoder);
        let calling = || on_direct3d.then(|| nvenc::DIRECT3D.enter());
        let first_submission = encoder.frames_submitted == 0;
        let sent = if ready_packet {
            Ok(())
        } else if on_direct3d && direct3d_fault == Some(encoder.frames_submitted) {
            Err(ffmpeg_next::Error::External)
        } else {
            let _inside = calling();
            encoder.send_frame(pts, raw_frame.timestamp, raw_frame.frame_number)
        };
        let rejected = sent.is_err();
        if let Err(error) = sent {
            if !by_card {
                return Err(error.into());
            }
            session_error = Some(error.to_string());
        }

        let mut keyframe_out = false;
        let mut encoded = None;
        let returned = ready_packet;
        while session_error.is_none() {
            let received = if std::mem::take(&mut ready_packet) {
                Ok(())
            } else {
                let _inside = calling();
                encoder.encoder.receive_packet(&mut encoder.packet)
            };
            match received {
                Ok(()) => {
                    let ready = Instant::now();
                    let elapsed = ready.duration_since(encode_start);
                    let encode_us = elapsed.as_micros();
                    encoded.get_or_insert(elapsed);
                    let packet_bytes = encoder.packet.data().unwrap_or_default();
                    let packet_is_key = encoder.packet.is_key();
                    let (nal_data, is_keyframe) = if opened_is_hevc {
                        // HEVC path: no parameter-set surgery — the encoders
                        // are configured to repeat VPS/SPS/PPS in-band. If a
                        // keyframe still lacks them and the extradata is
                        // Annex B, prepend it as a safety net.
                        let mut data = packet_bytes.to_vec();
                        let key = packet_is_key || eternal_wire::hevc::contains_keyframe(&data);
                        if key && !eternal_wire::hevc::contains_parameter_sets(&data) {
                            if let Some(extra) = encoder_extradata(&encoder.encoder) {
                                if extra.starts_with(&[0, 0, 0, 1]) || extra.starts_with(&[0, 0, 1])
                                {
                                    let mut with_headers =
                                        Vec::with_capacity(extra.len() + data.len());
                                    with_headers.extend_from_slice(&extra);
                                    with_headers.extend_from_slice(&data);
                                    data = with_headers;
                                }
                            }
                        }
                        (data, key)
                    } else {
                        if encoder.h264.needs_parameter_sets() {
                            encoder
                                .h264
                                .refresh_parameter_sets_from_extradata(encoder_extradata(
                                    &encoder.encoder,
                                ));
                        }
                        let (nal_data, au_info) = normalize_h264_payload_with_info(
                            packet_bytes,
                            packet_is_key,
                            &mut encoder.h264,
                            &encoder.opened_encoder,
                        );
                        let is_keyframe =
                            au_info.is_keyframe(packet_is_key, &encoder.opened_encoder);
                        (nal_data, is_keyframe)
                    };
                    keyframe_out |= is_keyframe;
                    if !opened_is_hevc {
                        encoder.observe_amf_diagnostics(
                            &nal_data,
                            raw_frame.frame_number,
                            packet_is_key,
                            is_keyframe,
                        );
                    }
                    if let Some(capture) = encoder.hevc_capture.as_mut() {
                        if let Err(error) = capture.observe(&nal_data, is_keyframe) {
                            warn!(%error, "Stopping opt-in HEVC diagnostic capture");
                            encoder.hevc_capture = None;
                        }
                    }

                    // AMF startup safety net: a keyframe went out but we still have no cached
                    // SPS/PPS (empty extradata and none inline), so the iPad can't build a format
                    // description. Nudge another IDR a few times — a later keyframe may carry the
                    // parameter sets inline and recover the stream.
                    if is_keyframe
                        && !opened_is_hevc
                        && is_amf_encoder(&encoder.opened_encoder)
                        && encoder.h264.needs_parameter_sets()
                        && amf_startup_idr_retries < 3
                    {
                        amf_startup_idr_retries += 1;
                        warn!(
                            retry = amf_startup_idr_retries,
                            "AMF keyframe still lacks SPS/PPS — forcing another IDR to recover"
                        );
                        shared.force_next_idr.store(true, Ordering::SeqCst);
                    }

                    let (timestamp, sequence) =
                        encoder.packet_origin((raw_frame.timestamp, raw_frame.frame_number));
                    let live = publisher.publish(|stats| {
                        stats.record_encode(
                            encode_us,
                            ready.duration_since(timestamp),
                            nal_data.len(),
                            current_bitrate,
                        );
                        shared.sharp_text.encoded();
                        crate::capture::heartbeat(&shared.hb_encode_frame_ms);
                    });
                    if live.is_none() {
                        info!("Encoder loop stopping (stop requested or generation superseded)");
                        return Ok(());
                    }

                    debug!(
                        frame = raw_frame.frame_number,
                        encode_us,
                        nal_bytes = nal_data.len(),
                        bitrate_bps = current_bitrate,
                        "Frame encoded"
                    );

                    #[cfg(windows)]
                    if is_keyframe
                        && encoder.opened_encoder.ends_with("_nvenc")
                        && tx.capacity() > 0
                    {
                        *shared.desktop_key_picture.lock() = Some(timestamp);
                    }
                    if returned && sequence < raw_frame.frame_number {
                        // The card keeps a picture back and returned with an
                        // older one. On a still desktop nothing else would
                        // bring out the newest.
                        shared.force_next_idr.store(true, Ordering::SeqCst);
                    }
                    let nal = NALUnit {
                        data: nal_data,
                        sequence,
                        timestamp,
                        encode_duration_us: encode_us,
                        is_keyframe,
                        large_hevc: (opened_is_hevc && too_large)
                            .then_some((raw_frame.width, raw_frame.height)),
                    };

                    if tx.capacity() == 0 {
                        shared.sharp_text.sending_waits(Instant::now());
                    }
                    if tx.blocking_send(nal).is_err() {
                        info!("NAL channel closed, stopping encoder");
                        return Ok(());
                    }
                }
                Err(e) if is_eagain(&e) => break,
                Err(e) if by_card => session_error = Some(e.to_string()),
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(watch) = nvenc_watch {
            if nvenc_reconfigured(&watch.finish()) {
                encoder.bitrate_change = None;
            } else if session_error.is_none() {
                session_error = Some("NVENC did not reconfigure the session's bitrate".to_string());
            }
        }
        // AMF can silently ignore a usage it doesn't implement. Check the
        // first output while we still have its original picture to retry.
        // Once a picture has come out, a later fault belongs to ordinary
        // card recovery. Let the returning card use this mode again.
        let opening_wait = encoder
            .amf_wait
            .as_ref()
            .filter(|_| first_submission && encoded.is_none());
        if opening_wait.is_some() {
            session_error.get_or_insert_with(|| "AMF held the opening picture".to_string());
        }
        if let Some(error) = session_error {
            if let Some(wait) = opening_wait {
                // Some drivers accept a usage at open but fail on input.
                // Give the same card its usual settings and the first
                // picture again before treating this as a card failure.
                wait.disable();
                warn!(%error, "Retrying AMF without waiting for output");
            } else if on_direct3d {
                nvenc::DIRECT3D.session_failed(&encoder.opened_encoder, &error);
            } else if let Some(change) = encoder.bitrate_change {
                change.live.refused().store(true, Ordering::Relaxed);
                warn!(
                    %error,
                    encoder = %encoder.opened_encoder,
                    bitrate = encoder.opened_bitrate,
                    "The encoder did not take the new bitrate on the open session; reopening it, as for its bitrate changes from now on"
                );
            } else {
                // A card that opened successfully can still stop taking
                // pictures. Keep capture and the connection running and
                // start the next picture on the processor.
                warn!(
                    %error,
                    encoder = %encoder.opened_encoder,
                    "The graphics encoder stopped working, continuing on libx264"
                );
                card.failed(Instant::now());
                background = None;
                stall_recovery = StallRecovery::default();
                failed_reopen = None;
            }
            // On an idle desktop this may have been the only changed
            // picture. Reuse it if the card refused it and we still have
            // the buffer. Otherwise ask capture to redraw from its cache.
            if rejected || opening_wait.is_some() {
                kept_frame = picture;
            }
            if kept_frame.is_none() {
                shared.force_next_idr.store(true, Ordering::SeqCst);
            }
            encoder_state = None;
            pending_keyframe = true;
            owed_keyframe = None;
            continue;
        }
        if qsv_change {
            encoder.bitrate_change = None;
        }
        if !given_again {
            let busy = converted + encoded.unwrap_or_else(|| encode_start.elapsed());
            if let Some(wait) = &mut encoder.amf_wait {
                let budget = crate::capture::frame_budget_for(encoder.opened_fps);
                if encoded.is_none()
                    || (encoder.frames_submitted > 1 && wait.too_slow(busy, budget))
                {
                    wait.disable();
                    encoder.amf_wait = None;
                    // Use the normal rate-limited IDR reopen. The old
                    // session keeps streaming if the new one fails.
                    pending_keyframe = true;
                }
            }
            shared.sharp_text.worked(busy);
            let (number, now) = (raw_frame.frame_number, Instant::now());
            if session_id.is_some()
                && encoder.opened_encoder.ends_with("_nvenc")
                && sleeping_card.picture(number, busy, now)
            {
                if let Some(card) = *shared.wake_adapter.lock() {
                    debug!("The graphics card encodes slowly; waking it");
                    crate::gpu_wake::wake(card, || true);
                }
            }
            if too_large && wide_screen.picture(by_card, number, busy, now) {
                info!(
                    now = if by_card {
                        "processor"
                    } else {
                        "graphics card"
                    },
                    "The encoder does not keep up with this large screen; the other one takes over"
                );
            }
        }
        owed_keyframe = OwedKeyframe::after_encode(
            owed_keyframe.take(),
            picture,
            keyframe_out,
            encode_start,
            keyframe_flush_wait(planned_fps, raw_frame.cached, cadence.pace()),
        );
    }

    info!("Capture channel closed, encoder shutting down");
    Ok(())
}

struct EncoderState {
    #[cfg(target_os = "macos")]
    native_converter: Option<vimage::Converter>,
    encoder: ffmpeg_next::codec::encoder::video::Encoder,
    /// BGRA to the encoder's YUV input, reading capture's buffer directly.
    scaler: Option<input::Scaler>,
    frame: ffmpeg_next::frame::Video,
    packet: ffmpeg_next::Packet,
    h264: H264BitstreamState,
    amf_diagnostics: Option<AmfBitstreamDiagnostics>,
    amf_wait: Option<amf::OutputWait>,
    hevc_capture: Option<HevcBitstreamCapture>,
    /// The FFmpeg encoder this session was opened with; a negotiated codec
    /// change (H.264 ↔ HEVC) requests a reopen.
    opened_encoder: String,
    /// Last applied bitrate. Hardware encoders reopen when this changes.
    opened_bitrate: u32,
    opened_fps: u32,
    /// Frames sent to this session. Its first frame is always an IDR.
    frames_submitted: u64,
    /// First frame's capture instant — the PTS epoch for this session.
    pts_epoch: Option<std::time::Instant>,
    last_pts: i64,
    /// Frames sent to this session that have not come back as packets. It
    /// belongs to the session because its PTS restart at 0: a frame the old
    /// session still held could otherwise label a new packet with the same
    /// PTS, seconds stale.
    in_flight: InFlightFrames,
    /// ETERNAL_LEGACY_PTS=1 restores the old dense frame-counter PTS at
    /// time_base 1/60 (escape hatch until the real-PTS path is verified on
    /// NVENC/AMF hardware).
    legacy_pts: bool,
    /// A hardware bitrate change made in place that the session has not yet
    /// been seen to take (see [`Unconfirmed`]).
    bitrate_change: Option<Unconfirmed>,
}

/// How an encoder takes a new bitrate on the open session, without the
/// reopen that costs a stutter. FFmpeg 7.1.1 checks the context's bitrate
/// before each frame in three of its encoders:
/// - libx264 applies bitrate and VBV changes through x264_encoder_reconfig.
/// - Quick Sync resets the session's rate control to it (qsvenc.c,
///   `update_bitrate` and `MFXVideoENCODE_Reset`), with no new sequence,
///   instead of its slow open.
/// - NVENC reconfigures the session (nvenc.c, `reconfig_encoder` and
///   `nvEncReconfigureEncoder`) with an IDR, if the card can change its
///   bitrate live (NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE), instead of a
///   new session.
///
/// AMF sets its bitrate only when it opens (amfenc_h264.c and
/// amfenc_hevc.c), and libx265 has no reconfigure, so both reopen, and ABR
/// steps up less often for them (see `AbrController::encoder_reopens`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveBitrate {
    X264,
    QsvReset,
    NvencReconfig,
}

impl LiveBitrate {
    fn of(encoder_name: &str) -> Option<Self> {
        if encoder_name == "libx264" {
            Some(Self::X264)
        } else if encoder_name.ends_with("_qsv") {
            Some(Self::QsvReset)
        } else if encoder_name.ends_with("_nvenc") {
            Some(Self::NvencReconfig)
        } else {
            None
        }
    }

    /// Set once a session refused a bitrate change in place: from then on,
    /// this launch, that encoder's bitrate changes reopen it, as before.
    fn refused(self) -> &'static std::sync::atomic::AtomicBool {
        static QSV: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static NVENC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static NEVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        match self {
            Self::QsvReset => &QSV,
            Self::NvencReconfig => &NVENC,
            Self::X264 => &NEVER,
        }
    }
}

/// Whether `encoder_name` takes a new bitrate on the open session, unless
/// `refused` says a session of its kind refused one.
fn takes_bitrate_in_place(encoder_name: &str, refused: impl Fn(LiveBitrate) -> bool) -> bool {
    LiveBitrate::of(encoder_name).is_some_and(|live| live == LiveBitrate::X264 || !refused(live))
}

/// Whether a session of `encoder_name` follows how many pictures come. All of
/// them give a picture its share of the bitrate at the frame rate they opened
/// with, whatever the pictures' times say, so half as many need twice the
/// bitrate. NVENC and libx264 take that in place. Measured with 60 of
/// 120 pictures a second at 15 Mbps: 7.5 Mbps, and 15 with 30 asked for
/// (`what_a_session_spends_when_fewer_pictures_come`). Quick Sync is not
/// measured, so it opens again as AMF has to.
fn follows_fewer_pictures(encoder_name: &str, refused: impl Fn(LiveBitrate) -> bool) -> bool {
    LiveBitrate::of(encoder_name).is_some_and(|live| live != LiveBitrate::QsvReset)
        && takes_bitrate_in_place(encoder_name, refused)
}

/// Whether a session of `encoder_name` opened for `opened_fps` also carries
/// `fps`, down to half as many, without opening again.
fn carries(
    encoder_name: &str,
    opened_fps: u32,
    fps: u32,
    refused: impl Fn(LiveBitrate) -> bool,
) -> bool {
    (opened_fps.div_ceil(2)..opened_fps).contains(&fps)
        && follows_fewer_pictures(encoder_name, refused)
}

/// What to ask of a session so that `real` bits go out in a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ask {
    bitrate: u32,
    fps: u32,
    real: u32,
}

impl Ask {
    /// For a session of `encoder_name` opened for `opened_fps`, or that opens
    /// for it, while the pictures of `planned_fps` a second of those offered
    /// share `real`.
    fn of(
        encoder_name: &str,
        opened_fps: u32,
        real: u32,
        (offered_fps, planned_fps): (u32, u32),
        refused: impl Fn(LiveBitrate) -> bool,
    ) -> Self {
        let (bitrate, fps) = if carries(encoder_name, opened_fps, planned_fps, refused) {
            (scaled(real, opened_fps, planned_fps), opened_fps)
        } else {
            (real, offered_fps)
        };
        Self { bitrate, fps, real }
    }
}

/// `bitrate_bps` times `by / of`.
fn scaled(bitrate_bps: u32, by: u32, of: u32) -> u32 {
    (u64::from(bitrate_bps) * u64::from(by) / u64::from(of.max(1))) as u32
}

fn refused_this_launch(live: LiveBitrate) -> bool {
    live.refused().load(Ordering::Relaxed)
}

/// A hardware bitrate change made in place, settled by the end of the frame
/// it goes in with: then the session took it, or it is replaced by one
/// opened at the new bitrate, so the session's bitrate never outlives an
/// unconfirmed change. Quick Sync applies it with that frame, and an error
/// there is its refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unconfirmed {
    live: LiveBitrate,
}

/// Whether NVENC reconfigured its session for a new bitrate, from FFmpeg's
/// lines while it took the change's frame. FFmpeg 7.1.1's nvenc.c
/// (`reconfig_encoder`) logs "avg bitrate change" at verbose level when it
/// calls nvEncReconfigureEncoder for one, and "failed to reconfigure nvenc"
/// when that fails; it returns no error either way, and skips the change
/// with no line on a card that cannot change its bitrate live. An IDR says
/// nothing: one the frame forced, or the GOP's own, comes out either way.
/// Anything but a reconfigure that ran and did not fail is a refusal.
fn nvenc_reconfigured(lines: &[String]) -> bool {
    lines.iter().any(|line| line.contains("avg bitrate change"))
        && !lines
            .iter()
            .any(|line| line.contains("failed to reconfigure nvenc"))
}

impl EncoderState {
    /// libx264's buffer: half a second of what goes out. FFmpeg takes a new
    /// size with the next picture. The context belongs to this encode thread.
    fn size_buffer(&mut self, ask: Ask) {
        if self.opened_encoder == "libx264" {
            unsafe {
                (*self.encoder.as_mut_ptr()).rc_buffer_size = (ask.real.max(500_000) / 2) as i32
            };
        }
    }

    /// The buffer is sized by what goes out, not by what is asked for: NVENC
    /// empties one twice as big at once, and a film came at one and a half
    /// times the bitrate for seconds.
    fn update_bitrate_without_reopening(&mut self, desired_encoder: &str, ask: Ask) -> bool {
        let (bitrate_bps, target_fps) = (ask.bitrate, ask.fps);
        if !takes_bitrate_in_place(&self.opened_encoder, refused_this_launch)
            || desired_encoder != self.opened_encoder
            || target_fps != self.opened_fps
            || bitrate_bps == self.opened_bitrate
        {
            return false;
        }
        // Preserve the encoder's reference frames, PTS epoch and buffers
        // instead of allocating a second encoder for every ABR step. Other
        // encoders retain the existing reopen path.
        self.encoder.set_bit_rate(bitrate_bps.max(500_000) as usize);
        if self.opened_encoder == "libx264" {
            self.encoder
                .set_max_bit_rate(bitrate_bps.max(500_000) as usize);
            // A half-second VBV is enabled at open, as required for x264's live
            // bitrate reconfiguration.
            self.size_buffer(ask);
            info!(
                from = self.opened_bitrate,
                to = bitrate_bps,
                goes_out = ask.real,
                "Updated software encoder bitrate"
            );
        } else {
            let live = LiveBitrate::of(&self.opened_encoder).expect("takes it in place");
            if live == LiveBitrate::NvencReconfig {
                // NVENC sizes the VBV to two seconds of the bitrate when it
                // opens, and reconfigures it with the bitrate, as a session
                // opened at it would have.
                unsafe {
                    (*self.encoder.as_mut_ptr()).rc_buffer_size =
                        (ask.real.max(500_000) as i32).saturating_mul(2)
                };
            }
            // Quick Sync opened in VBR with no maximum rate or buffer size,
            // so only the target changes.
            self.bitrate_change = Some(Unconfirmed { live });
            info!(
                from = self.opened_bitrate,
                to = bitrate_bps,
                goes_out = ask.real,
                encoder = %self.opened_encoder,
                "Updated hardware encoder bitrate without reopening"
            );
        }
        self.opened_bitrate = bitrate_bps;
        true
    }

    /// Opens a session for captures of `capture_width`x`capture_height`,
    /// at their [`encoded_size`].
    #[allow(clippy::too_many_arguments)]
    fn new(
        publisher: Publisher,
        encoder_name: &str,
        capture_width: u32,
        capture_height: u32,
        bitrate_bps: u32,
        target_fps: u32,
        input_mode: &mut EncoderInput,
        opening: Opening,
        progress: &mut dyn FnMut(),
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let (width, height) = encoded_size(capture_width, capture_height);
        info!(encoder = encoder_name, width, height, bitrate_bps, target_fps,
            input = ?input_mode, "Opening encoder session");
        if (width, height) != (capture_width, capture_height) {
            info!(
                capture_size = %format_args!("{capture_width}x{capture_height}"),
                encoded_size = %format_args!("{width}x{height}"),
                "Encoding without the capture's odd last column or row"
            );
        }
        let codec = ffmpeg_next::encoder::find_by_name(encoder_name)
            .ok_or_else(|| format!("{} codec not found in FFmpeg", encoder_name))?;
        // AVCodec owns this terminated static list. A null list means that
        // native BGRA support is unknown, so Auto retains the YUV path.
        let supported = unsafe {
            let mut ptr = (*codec.as_ptr()).pix_fmts;
            let mut formats = Vec::new();
            while !ptr.is_null() && *ptr != ffmpeg_next::ffi::AVPixelFormat::AV_PIX_FMT_NONE {
                formats.push(ffmpeg_next::format::Pixel::from(*ptr));
                ptr = ptr.add(1);
            }
            formats
        };
        info!(encoder = encoder_name, advertised_formats = ?supported, input = ?input_mode, "Encoder advertised input formats");
        let opened = open_at_input(input_mode, encoder_name, &supported, |pixel_format| {
            Self::open_at(
                publisher,
                codec,
                encoder_name,
                (width, height),
                bitrate_bps,
                target_fps,
                pixel_format,
                opening,
                &mut *progress,
            )
        });
        // One that goes on in the background is tried at YUV420 there.
        if let Err(error) = &opened {
            if let Some(still) = error.downcast_ref::<StillOpening>() {
                if let Some(open) = still.1.lock().as_mut() {
                    open.yuv_retry = input::retries_as_yuv(*input_mode, open.args.pixel_format);
                }
            }
        }
        opened
    }

    #[allow(clippy::too_many_arguments)]
    fn open_at(
        publisher: Publisher,
        codec: ffmpeg_next::Codec,
        encoder_name: &str,
        (width, height): (u32, u32),
        bitrate_bps: u32,
        target_fps: u32,
        pixel_format: ffmpeg_next::format::Pixel,
        opening: Opening,
        progress: &mut dyn FnMut(),
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let args = SessionArgs {
            encoder_name: encoder_name.to_string(),
            size: (width, height),
            bitrate_bps,
            target_fps,
            pixel_format,
            legacy_pts: std::env::var("ETERNAL_LEGACY_PTS").is_ok_and(|v| v.trim() == "1"),
        };
        let session = args.clone();
        let context = move || session_context(codec, &session);
        match open_encoder(context, encoder_name, opening, progress) {
            Opened::Now(result) => Self::opened(publisher, result, &args),
            Opened::Behind(pending) => Err(Box::new(StillOpening(
                encoder_name.to_string(),
                parking_lot::Mutex::new(Some(BackgroundOpen {
                    pending,
                    args,
                    yuv_retry: false,
                })),
            ))),
        }
    }

    /// The session from an open that returned with `result`, or its error.
    fn opened(
        publisher: Publisher,
        result: OpenResult,
        args: &SessionArgs,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Self::opened_with(publisher, result, args, crate::gpu::nvidia_adapters)
    }

    fn opened_with(
        publisher: Publisher,
        result: OpenResult,
        args: &SessionArgs,
        read_adapters: impl FnOnce() -> Vec<NvidiaAdapter>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let SessionArgs {
            ref encoder_name,
            size: (width, height),
            bitrate_bps,
            target_fps,
            pixel_format,
            legacy_pts,
        } = *args;
        let encoder_name = encoder_name.as_str();
        let encoder = match result {
            Ok(Ok(encoder)) => encoder,
            Ok(Err(error)) => {
                note_nvidia_driver(publisher, encoder_name, error, read_adapters);
                let code: i32 = error.into();
                return Err(format!("{encoder_name} open failed: FFmpeg code={code} error={error}; {width}x{height} input={pixel_format:?} bitrate={bitrate_bps} fps={target_fps}").into());
            }
            Err(stall) => {
                return Err(Box::new(OpenStalled(format!("{encoder_name} open failed: {stall}; {width}x{height} input={pixel_format:?} bitrate={bitrate_bps} fps={target_fps}"))));
            }
        };
        log_encoder_configuration(encoder_name, &encoder);
        info!(
            width,
            height,
            bitrate = bitrate_bps,
            fps = target_fps,
            encoder = encoder_name,
            input = ?pixel_format,
            "Encoder opened"
        );
        let mut h264 = H264BitstreamState::default();
        h264.refresh_parameter_sets_from_extradata(encoder_extradata(&encoder));

        #[cfg(target_os = "macos")]
        let native_converter = if pixel_format == ffmpeg_next::format::Pixel::YUV420P {
            match vimage::Converter::new() {
                Ok(converter) => {
                    info!("Accelerate BGRA->YUV420P converter ready");
                    Some(converter)
                }
                Err(error) => {
                    warn!(%error, "Using swscale color conversion");
                    None
                }
            }
        } else {
            None
        };
        // Where Accelerate converts, swscale is only its fallback, so it
        // keeps no threads waiting.
        #[cfg(target_os = "macos")]
        let threads = if native_converter.is_some() {
            1
        } else {
            input::scaler_threads()
        };
        #[cfg(not(target_os = "macos"))]
        let threads = input::scaler_threads();
        let scaler = input::conversion_context(pixel_format, width, height, threads)?;
        if let Some(scaler) = &scaler {
            info!(
                output = ?pixel_format,
                threads = scaler.threads(),
                "swscale BGRA conversion context created"
            );
        }

        let amf_wait = amf::CARDS.output_wait(encoder_name, &encoder);
        Ok(Self {
            #[cfg(target_os = "macos")]
            native_converter,
            encoder,
            scaler,
            frame: ffmpeg_next::frame::Video::new(pixel_format, width, height),
            packet: ffmpeg_next::Packet::empty(),
            h264,
            amf_diagnostics: AmfBitstreamDiagnostics::new(encoder_name),
            amf_wait,
            hevc_capture: HevcBitstreamCapture::for_encoder(encoder_name),
            opened_encoder: encoder_name.to_string(),
            opened_bitrate: bitrate_bps,
            opened_fps: target_fps,
            frames_submitted: 0,
            pts_epoch: None,
            last_pts: -1,
            in_flight: InFlightFrames::default(),
            legacy_pts,
            bitrate_change: None,
        })
    }

    fn next_pts(&mut self, captured: Instant, frame_number: u64) -> i64 {
        let pts = if self.legacy_pts {
            frame_number as i64
        } else {
            let epoch = *self.pts_epoch.get_or_insert(captured);
            captured.saturating_duration_since(epoch).as_micros() as i64
        };
        // Strict monotonicity (keepalive resends, a picture given again with
        // its capture number and time, and clock quirks).
        let pts = pts.max(self.last_pts + 1);
        self.last_pts = pts;
        pts
    }

    fn send_frame(
        &mut self,
        pts: i64,
        captured: Instant,
        frame_number: u64,
    ) -> Result<(), ffmpeg_next::Error> {
        #[cfg(target_os = "linux")]
        if self.opened_encoder.ends_with("_vaapi") {
            vaapi::submit(&mut self.encoder, &self.frame)?;
        } else {
            self.encoder.send_frame(&self.frame)?;
        }
        #[cfg(not(target_os = "linux"))]
        self.encoder.send_frame(&self.frame)?;
        self.frames_submitted += 1;
        self.in_flight.submitted(pts, captured, frame_number);
        Ok(())
    }

    /// Capture time and number of the frame in `self.packet`. An encoder
    /// with output delay (a hardware encoder can hold frames) returns an
    /// earlier frame than the one just submitted.
    fn packet_origin(&mut self, just_submitted: (Instant, u64)) -> (Instant, u64) {
        self.in_flight
            .take(self.packet.pts())
            .unwrap_or(just_submitted)
    }

    /// Converts a capture whose rows lie `row_bytes` apart into `self.frame`:
    /// its top-left `self.frame`-sized part, pixel for pixel, which leaves an
    /// odd last column or row out (see [`encoded_size`]).
    fn convert(&mut self, rows: &[u8], row_bytes: usize) -> Result<(), ffmpeg_next::Error> {
        let (width, height) = (self.frame.width(), self.frame.height());
        #[cfg(target_os = "macos")]
        if let Some(converter) = self.native_converter.as_ref() {
            match converter.convert(rows, width, height, row_bytes, &mut self.frame) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    warn!(%error, "Using swscale after native color conversion failed");
                    self.native_converter = None;
                }
            }
        }
        if let Some(scaler) = self.scaler.as_mut() {
            return input::convert_packed_bgra(scaler, rows, row_bytes, &mut self.frame);
        }
        // BGRA input: the encoder converts. Its frame takes a copy,
        // so capture's buffer is free before the encoder can block.
        let picture_bytes = width as usize * 4;
        let stride = self.frame.stride(0);
        let bgra_plane = self.frame.data_mut(0);
        for y in 0..height as usize {
            bgra_plane[y * stride..][..picture_bytes]
                .copy_from_slice(&rows[y * row_bytes..][..picture_bytes]);
        }
        Ok(())
    }

    fn accepts_frame(&self, width: u32, height: u32) -> bool {
        encoded_size(width, height) == (self.frame.width(), self.frame.height())
    }

    fn observe_amf_diagnostics(
        &mut self,
        normalized_packet: &[u8],
        sequence: u64,
        packet_is_key: bool,
        is_keyframe: bool,
    ) {
        if let Some(diagnostics) = self.amf_diagnostics.as_mut() {
            diagnostics.observe_packet(normalized_packet, sequence, packet_is_key, is_keyframe);
        }
    }
}

/// A compiled-in encoder may have no usable device or driver. Try each other
/// Windows backend once before using the CPU. Explicit software selection
/// never enters this path, and non-Windows backends keep their own fallback.
/// Capture time and number of each frame still inside the encoder, by pts. A
/// packet must carry the capture time of the frame it encodes: stamping it
/// with the frame just submitted let NVENC's held frame (the startup frame,
/// or a previous viewer's last frame) pass as new, so a new viewer's first
/// keyframe showed an old desktop. It also skewed the latency reported to
/// the iPad by one frame.
#[derive(Default)]
struct InFlightFrames(std::collections::VecDeque<(i64, Instant, u64)>);

impl InFlightFrames {
    const LIMIT: usize = 64;

    fn submitted(&mut self, pts: i64, captured: Instant, number: u64) {
        if self.0.len() >= Self::LIMIT {
            self.0.pop_front();
        }
        self.0.push_back((pts, captured, number));
    }

    /// Frames are emitted in pts order (no B-frames), so older entries
    /// were dropped by the encoder and can go.
    fn take(&mut self, pts: Option<i64>) -> Option<(Instant, u64)> {
        let pts = pts?;
        while let Some(&(front, captured, number)) = self.0.front() {
            if front > pts {
                return None;
            }
            self.0.pop_front();
            if front == pts {
                return Some((captured, number));
            }
        }
        None
    }
}

type OpenResult = Result<
    Result<ffmpeg_next::codec::encoder::video::Encoder, ffmpeg_next::Error>,
    crate::stall::Stall,
>;

/// What streams while an encoder session opens, which sets its time limit
/// and how long it is waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opening {
    /// Nothing: the pipeline's last resort, libx264, or a reopen at a new
    /// capture size, which the old session cannot encode.
    First,
    /// As `First`, with another encoder to try if this one fails: every
    /// first open but libx264's. FFmpeg's errors while it opens are logged
    /// as warnings (see [`crate::diagnostics::while_probing`]). One in the
    /// lane is waited for only until the pipeline's first picture is due,
    /// at the instant given (see [`FIRST_PICTURE_WAIT`]): then it goes on
    /// opening in the background while libx264 streams. The instant holds
    /// whatever came before the open: a fallback's earlier tries, a BGRA
    /// open retried at YUV420, a call's thread that was slow to start.
    Probe(Instant),
    /// A probe while the previous NVENC session still owns a slot.
    Replacing(Instant),
    /// The live session, which goes on if the reopen is given up on. The
    /// picture freezes until then, so the limit is shorter.
    Reopen,
    /// A reopen in the lane while a session that needs none streams
    /// (libx264): it opens in the background, and the stream goes on
    /// meanwhile, so it has a first open's limits (see [`opens_behind`]).
    Behind,
}

/// How long a pipeline may go without a picture, from its first try of an
/// encoder in the lane. The iPad gives up on a session after 10 s without
/// one. A hardware open that hung was waited for up to its 15 s limit, so
/// libx264 took over too late, and the iPad showed no picture (field
/// triage, Nov 2026). Past this, libx264 streams while the open goes on in
/// the background, and the stream switches to it if it opens within its
/// limit. Above the slowest NVENC and AMF opens in the field (2.6 s and
/// 1.2 s) and Quick Sync's p99 (3.2 s): the few slower Quick Sync opens
/// start on libx264 for a moment.
const FIRST_PICTURE_WAIT: Duration = Duration::from_secs(3);

/// An encoder open that returned, or one that goes on in the background.
enum Opened {
    Now(OpenResult),
    Behind(PendingOpen),
}

type PendingOpen =
    crate::stall::Pending<Result<ffmpeg_next::codec::encoder::video::Encoder, ffmpeg_next::Error>>;

/// A codec context to open, made again for each try: FFmpeg keeps none that
/// failed.
trait NewContext:
    Fn() -> Result<ffmpeg_next::codec::encoder::video::Video, ffmpeg_next::Error> + Send + 'static
{
}

impl<T> NewContext for T where
    T: Fn() -> Result<ffmpeg_next::codec::encoder::video::Video, ffmpeg_next::Error>
        + Send
        + 'static
{
}

/// Open an encoder with its options. An encoder that opens under FFmpeg's
/// process-wide lock opens under its time limit (see [`crate::stall`]); one
/// that returns after it is closed on the call's thread.
fn open_encoder(
    context: impl NewContext,
    encoder_name: &str,
    opening: Opening,
    progress: &mut dyn FnMut(),
) -> Opened {
    open_encoder_on(
        crate::stall::lanes(),
        context,
        encoder_name,
        opening,
        progress,
    )
}

/// [`encoder_options`] with what depends on the size and the frame rate.
fn open_options<'a>(
    name: &'a str,
    encoder: &ffmpeg_next::codec::encoder::video::Video,
) -> ffmpeg_next::Dictionary<'a> {
    let mut options = encoder_options(name);
    if name == "h264_amf" {
        let fps = encoder.frame_rate();
        let fps = (fps.numerator().max(1) as u32).div_ceil(fps.denominator().max(1) as u32);
        let level = h264_level(encoder.width(), encoder.height(), fps);
        options.set("level", level);
    }
    options
}

fn open_encoder_on(
    lanes: &'static crate::stall::Lanes,
    context: impl NewContext,
    encoder_name: &str,
    opening: Opening,
    mut progress: &mut dyn FnMut(),
) -> Opened {
    let name = encoder_name.to_string();
    let probing = matches!(opening, Opening::Probe(_) | Opening::Replacing(_));
    // On the thread that makes the call, where FFmpeg logs.
    let open = move || {
        let open = || {
            if cfg!(windows) && name.ends_with("_nvenc") {
                return nvenc::open(&name, &context);
            }
            if cfg!(windows) && name.ends_with("_amf") {
                return amf::open(&name, &context);
            }
            let encoder = context()?;
            let options = open_options(&name, &encoder);
            encoder.open_with(options)
        };
        if probing {
            crate::diagnostics::while_probing(open)
        } else {
            open()
        }
    };
    if !takes_codec_lock(encoder_name) {
        return Opened::Now(Ok(open()));
    }
    let limits = open_limits(encoder_name, opening);
    match crate::stall::start_on(lanes, crate::stall::Call::EncoderOpen, limits, open) {
        Ok(pending) => match wait_or_park(pending, opening, &mut progress) {
            Ok(result) => Opened::Now(result),
            Err(pending) => Opened::Behind(pending),
        },
        Err(stall) => Opened::Now(Err(stall)),
    }
}

/// Waits for an open in the lane as `opening` says: to its limit, until the
/// first picture is due, or not at all. Err: it goes on, parked.
fn wait_or_park<T, N: Fn() -> Instant>(
    mut pending: crate::stall::Pending<T, N>,
    opening: Opening,
    progress: &mut impl FnMut(),
) -> Result<Result<T, crate::stall::Stall>, crate::stall::Pending<T, N>> {
    let waited = match opening {
        Opening::Probe(by) | Opening::Replacing(by) => pending.wait_until(by, progress),
        Opening::Behind => None,
        Opening::First | Opening::Reopen => pending.wait_up_to(Duration::MAX, progress),
    };
    if let Some(result) = waited {
        return Ok(result);
    }
    match pending.park() {
        Some(result) => Ok(result),
        None => Err(pending),
    }
}

/// A pipeline's first open of `encoder_name`, whose first picture is due
/// `by`: anything but libx264 has another encoder after it.
fn first_open(encoder_name: &str, by: Instant) -> Opening {
    if encoder_name == "libx264" {
        Opening::First
    } else {
        Opening::Probe(by)
    }
}

fn open_limits(encoder_name: &str, opening: Opening) -> crate::stall::Limits {
    match opening {
        Opening::First | Opening::Probe(_) | Opening::Replacing(_) | Opening::Behind => {
            crate::stall::encoder_open_limits(encoder_name)
        }
        Opening::Reopen => crate::stall::encoder_reopen_limits(encoder_name),
    }
}

/// The longest side a graphics card encodes as H.264: a Radeon RX 7600S, the
/// graphics part of a Ryzen 7 7800X3D and a GeForce RTX 5080 all open
/// 4096x4096 and refuse 4098x1440. As HEVC they take 8192x4320. Both AMD
/// ones refuse a tall screen, 1440x5120, as HEVC too, and the NVIDIA one
/// takes it (measured December 2026).
const H264_HARDWARE_MAX_SIDE: u32 = 4096;

fn exceeds_h264_hardware((width, height): (u32, u32)) -> bool {
    let (width, height) = encoded_size(width, height);
    width.max(height) > H264_HARDWARE_MAX_SIDE
}

/// Whether a capture of `size` is too large for `encoder_name`, a graphics
/// card's H.264 encoder. Its HEVC encoder takes such a screen. The processor
/// does when the card refuses that too, and for a client that doesn't show
/// it: no H.264 open is tried that is known to fail.
fn too_large_for_h264(encoder_name: &str, size: (u32, u32)) -> bool {
    exceeds_h264_hardware(size)
        && is_hardware_encoder(encoder_name)
        && !is_hevc_encoder(encoder_name)
}

/// Whether a frame is to be encoded as HEVC: the user prefers it, or the
/// screen is `too_large` for H.264 on the card, and the connected client
/// decodes it (`client`, None while there is none). A frame left over once
/// the client went doesn't take a large screen's session from it.
fn wants_hevc(too_large: bool, preferred: bool, client: Option<bool>) -> bool {
    client.map_or(too_large, |decodes| decodes && (preferred || too_large))
}

/// The encoder a frame prefers: the H.265 encoder for `encoder_name` when
/// HEVC is wanted (see [`wants_hevc`]) and has not failed, if FFmpeg has it;
/// else `encoder_name`. `warned` says once that there is none.
fn preferred_encoder(
    encoder_name: &str,
    hevc_wanted: bool,
    hevc_open_failed: bool,
    warned: &mut bool,
) -> String {
    if !hevc_wanted || hevc_open_failed {
        return encoder_name.to_string();
    }
    match hevc_encoder_for(encoder_name) {
        Some(hevc) if ffmpeg_next::encoder::find_by_name(hevc).is_some() => hevc.to_string(),
        _ => {
            if !*warned {
                *warned = true;
                warn!(
                    encoder = %encoder_name,
                    "HEVC requested but no H.265 encoder is available — staying on H.264"
                );
            }
            encoder_name.to_string()
        }
    }
}

/// Drops an HEVC open going on in the background once the frame prefers
/// H.264 (HEVC turned off, or a client that decodes only H.264): adopted,
/// it would replace a session the client can decode with one it may not.
/// The session that streams meanwhile goes on. True when one was dropped;
/// its result is released when it returns.
fn drop_obsolete_background(background: &mut Option<Behind>, preferred: &str) -> bool {
    let obsolete = background.as_ref().is_some_and(|behind| {
        is_hevc_encoder(behind.open.encoder()) && !is_hevc_encoder(preferred)
    });
    if let Some(behind) = background.take_if(|_| obsolete) {
        info!(
            encoder = behind.open.encoder(),
            preferred,
            "The codec changed while an encoder opened in the background; that session will not be used"
        );
    }
    obsolete
}

/// Whether a reopen from the `current` session to `wanted` opens in the
/// background: libx264 needs no lane, so it streams on while an encoder in
/// the lane opens, instead of freezing for as long as the open takes.
fn opens_behind(current: &str, wanted: &str) -> bool {
    !takes_codec_lock(current) && takes_codec_lock(wanted)
}

/// What a session opens with, to finish an open that returns later.
#[derive(Clone)]
struct SessionArgs {
    encoder_name: String,
    size: (u32, u32),
    bitrate_bps: u32,
    target_fps: u32,
    pixel_format: ffmpeg_next::format::Pixel,
    legacy_pts: bool,
}

/// A codec context set up for the session `args` ask for, not open yet.
fn session_context(
    codec: ffmpeg_next::Codec,
    args: &SessionArgs,
) -> Result<ffmpeg_next::codec::encoder::video::Video, ffmpeg_next::Error> {
    let context = ffmpeg_next::codec::Context::new_with_codec(codec);
    let mut encoder = context.encoder().video()?;

    encoder.set_width(args.size.0);
    encoder.set_height(args.size.1);
    encoder.set_format(args.pixel_format);
    #[cfg(target_os = "linux")]
    if args.encoder_name.ends_with("_vaapi") {
        vaapi::configure(&mut encoder)?;
    }
    if args.legacy_pts {
        encoder.set_time_base(ffmpeg_next::Rational(1, 60));
    } else {
        // Microsecond PTS from real capture times: rate control finally
        // sees the true cadence (idle keepalives, 30 fps modes) instead of
        // being told every frame is 1/60s apart.
        encoder.set_time_base(ffmpeg_next::Rational(1, 1_000_000));
        encoder.set_frame_rate(Some(ffmpeg_next::Rational(
            args.target_fps.max(1) as i32,
            1,
        )));
    }
    let bitrate = args.bitrate_bps.max(500_000);
    encoder.set_max_b_frames(0);
    encoder.set_bit_rate(bitrate as usize);
    if args.encoder_name == "libx264" {
        // x264 can only reconfigure bitrate when VBV was enabled at open.
        // Limit bursts to half a second at the current target bitrate.
        encoder.set_max_bit_rate(bitrate as usize);
        unsafe { (*encoder.as_mut_ptr()).rc_buffer_size = (bitrate / 2) as i32 };
    }
    encoder.set_gop(30);
    configure_encoder_flags(&mut encoder, &args.encoder_name);
    Ok(encoder)
}

/// An encoder session that opens in the background while libx264 streams.
struct BackgroundOpen {
    pending: PendingOpen,
    args: SessionArgs,
    /// An Automatic BGRA open: if it fails, YUV420 is tried, as
    /// [`open_at_input`] tries it for an open that fails while waited for.
    yuv_retry: bool,
}

impl BackgroundOpen {
    fn encoder(&self) -> &str {
        &self.args.encoder_name
    }

    /// The session once its open returned, or the open's error; past its
    /// limit, its stall. None while it opens within its limit. A BGRA open
    /// that failed is tried again at YUV420 with `retry_yuv`, and `input`
    /// keeps YUV420 for the pipeline's later opens: the error comes back only
    /// if that fails too, so an encoder that works at YUV420 is not left for
    /// the launch.
    fn poll(
        &mut self,
        publisher: Publisher,
        input: &mut EncoderInput,
        retry_yuv: impl FnOnce(
            &SessionArgs,
        )
            -> Result<EncoderState, Box<dyn std::error::Error + Send + Sync>>,
    ) -> Option<Result<EncoderState, Box<dyn std::error::Error + Send + Sync>>> {
        let result = self.pending.poll()?;
        let opened = EncoderState::opened(publisher, result, &self.args);
        let Err(error) = &opened else {
            return Some(opened);
        };
        if !std::mem::take(&mut self.yuv_retry) || is_open_stall(error.as_ref()) {
            return Some(opened);
        }
        warn!(
            encoder = %self.args.encoder_name,
            %error,
            "Encoder did not open with BGRA input; using YUV420 for this stream"
        );
        *input = EncoderInput::Yuv420;
        match retry_yuv(&self.args) {
            Err(error) if is_still_opening(error.as_ref()) => {
                *self = take_still_opening(error.as_ref()).expect("the open going on");
                None
            }
            retried => Some(retried),
        }
    }
}

/// An open in the lane that had not returned when its wait ended and goes
/// on in the background, carried out of [`EncoderState::new`] to the encode
/// loop, which streams on libx264 meanwhile.
struct StillOpening(String, parking_lot::Mutex<Option<BackgroundOpen>>);

impl std::fmt::Debug for StillOpening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StillOpening").field(&self.0).finish()
    }
}

impl std::fmt::Display for StillOpening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} has not opened yet", self.0)
    }
}

impl std::error::Error for StillOpening {}

fn is_still_opening(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error.is::<StillOpening>()
}

/// The open that goes on in the background, from the error that carries it.
fn take_still_opening(
    error: &(dyn std::error::Error + Send + Sync + 'static),
) -> Option<BackgroundOpen> {
    error.downcast_ref::<StillOpening>()?.1.lock().take()
}

/// Encoders FFmpeg 7.1 opens under its one process-wide lock
/// (FF_CODEC_CAP_NOT_INIT_THREADSAFE): the NVENC, AMF and QSV hardware
/// encoders, which wait on a graphics driver, and libx265. While one of them
/// is stuck holding the lock, any other would block behind it, so they share
/// one time-limited lane. libx264 and VideoToolbox do not take the lock.
fn takes_codec_lock(encoder_name: &str) -> bool {
    encoder_name == "libx265"
        || ["_nvenc", "_amf", "_qsv", "_vaapi"]
            .iter()
            .any(|suffix| encoder_name.ends_with(suffix))
}

/// `vendors_present` lists the graphics cards' vendors when the fallback
/// runs (see [`crate::gpu::vendors_present`]). The encoders of the vendors
/// listed are tried first, so a PC with a working one never probes the
/// others: AMF on a PC without an AMD card only logs that its DLL failed to
/// load. Every other hardware encoder is still tried after them, because
/// Windows does not list every card that can encode (an NVIDIA card in TCC
/// mode). A hybrid laptop lists both of its cards; an unknown vendor moves
/// no encoder. With no list, the order is NVENC, AMF, Quick Sync, as before.
///
/// `failed` is the encoder that failed first, and why. If every encoder
/// fails, one error names each and its reason: their FFmpeg errors were
/// warnings while they were tried.
fn open_remaining_encoders<T>(
    (failed, why): (&str, &str),
    vaapi_vendor: Option<GpuVendor>,
    vendors_present: impl FnOnce() -> Option<Vec<GpuVendor>>,
    mut open: impl FnMut(&str) -> Result<T, Box<dyn std::error::Error + Send + Sync>>,
) -> Result<(&'static str, T), Box<dyn std::error::Error + Send + Sync>> {
    // The Mac build links an LGPL FFmpeg without libx264, and a silent
    // software encode at Duo size would be unusable anyway.
    #[cfg(target_os = "macos")]
    if failed.ends_with("_videotoolbox") {
        return Err(format!(
            "{why}: {failed} failed to open and the macOS host has no software encoder fallback"
        )
        .into());
    }
    // Open errors already start with the encoder's name.
    let mut reasons = vec![why.to_string()];
    let note = |reasons: &mut Vec<String>, name: &str, reason: String| {
        reasons.push(if reason.starts_with(name) {
            reason
        } else {
            format!("{name}: {reason}")
        });
    };
    let mut hardware = if matches!(
        failed,
        "h264_nvenc" | "h264_amf" | "h264_qsv" | "h264_vaapi"
    ) {
        vec![
            ("h264_nvenc", GpuVendor::Nvidia),
            ("h264_amf", GpuVendor::Amd),
            ("h264_qsv", GpuVendor::Intel),
        ]
    } else {
        Vec::new()
    };
    // A failed Quick Sync, AMF or NVENC open can still leave a working
    // render node. Try it before probing codecs for absent hardware.
    if !hardware.is_empty() {
        if let Some(vendor) = vaapi_vendor {
            hardware.push(("h264_vaapi", vendor));
        }
    }
    let vendors = if hardware.is_empty() {
        None
    } else {
        vendors_present()
    };
    if let Some(vendors) = &vendors {
        // A stable sort: each group keeps NVENC, AMF, Quick Sync.
        hardware.sort_by_key(|(_, vendor)| !vendors.contains(vendor));
    }
    for (name, vendor) in hardware {
        if name == failed {
            continue;
        }
        if vendors
            .as_ref()
            .is_some_and(|vendors| !vendors.contains(&vendor))
        {
            info!(
                encoder = name,
                %vendor,
                "No graphics card from this vendor is listed; trying its encoder after the listed ones"
            );
        }
        match open(name) {
            Ok(state) => return Ok((name, state)),
            // Every other open in the lane would wait behind it.
            Err(error) if is_still_opening(error.as_ref()) => {
                info!(
                    encoder = name,
                    "Hardware encoder is still opening; libx264 streams while it opens in the background"
                );
                break;
            }
            Err(error) => {
                warn!(encoder = name, %error, "Hardware encoder did not open");
                note(&mut reasons, name, error.to_string());
            }
        }
    }
    warn!("No hardware encoder opened; falling back to libx264 (software)");
    open("libx264")
        .map(|state| ("libx264", state))
        .inspect_err(|error| {
            note(&mut reasons, "libx264", error.to_string());
            error!(encoders = %reasons.join(" | "), "No encoder could open");
        })
}

/// The oldest NVIDIA driver the bundled FFmpeg 7.1.1's NVENC opens with. Its
/// NVENC headers are nv-codec-headers 13.0.19 (Video Codec SDK 13.0), whose
/// README requires driver 570.0 or newer on Windows. Older drivers fail with
/// "Driver does not support the required nvenc API version", and FFmpeg 7.1
/// prints the minimum as "(unknown)".
pub const NVENC_MIN_DRIVER: &str = "570";
/// [`NVENC_MIN_DRIVER`] in hundredths, as [`nvidia_release`] returns it.
const NVENC_MIN_RELEASE: u32 = 57_000;

pub(crate) struct NvidiaAdapter {
    pub(crate) device_id: u32,
    pub(crate) driver_version: Option<u64>,
}

/// Collect the hardware NVIDIA adapters from a complete scan. An enumeration
/// or description error leaves both the cards and their driver versions unknown.
#[cfg(any(windows, test))]
pub(crate) fn nvidia_adapters_listed<A, E>(
    mut enumerate: impl FnMut(u32) -> Result<Option<A>, E>,
    mut describe: impl FnMut(&A) -> Result<(GpuVendor, u32, bool), E>,
    mut driver_version: impl FnMut(&A) -> Option<u64>,
) -> Vec<NvidiaAdapter> {
    let mut adapters = Vec::new();
    for index in 0.. {
        let adapter = match enumerate(index) {
            Ok(Some(adapter)) => adapter,
            Ok(None) => break,
            Err(_) => return Vec::new(),
        };
        let Ok((vendor, device_id, software)) = describe(&adapter) else {
            return Vec::new();
        };
        if vendor == GpuVendor::Nvidia && !software {
            adapters.push(NvidiaAdapter {
                device_id,
                driver_version: driver_version(&adapter),
            });
        }
    }
    adapters
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NvidiaDriverUpdate {
    Unsupported,
    Supported,
    Unknown,
}

/// The PCI ID Repository lists the last pre-Maxwell GPU at 0x130B (GK110)
/// and the first Maxwell GPU at 0x1340 (GM108). A single Maxwell or newer
/// adapter is enough for a driver update to be worth trying.
/// See <https://pci-ids.ucw.cz/read/PC/10de>.
fn nvidia_card(adapters: &[NvidiaAdapter]) -> NvidiaDriverUpdate {
    if adapters.is_empty() {
        NvidiaDriverUpdate::Unknown
    } else if adapters.iter().any(|adapter| adapter.device_id >= 0x1340) {
        NvidiaDriverUpdate::Supported
    } else {
        NvidiaDriverUpdate::Unsupported
    }
}

/// NVIDIA's driver number in hundredths (56607 for 566.07) from the Windows
/// driver version packed as DXGI reports it (32.0.15.6607): the last digit
/// of the third part followed by the four digits of the fourth.
fn nvidia_release(windows_version: u64) -> u32 {
    let third = ((windows_version >> 16) & 0xffff) as u32;
    let fourth = (windows_version & 0xffff) as u32;
    (third % 10) * 10_000 + fourth
}

/// FFmpeg 7.1 propagates -1 from the DLL loader, which ffmpeg-next reports
/// as EPERM. ENOSYS also covers unsupported parameters, so update advice
/// requires a known driver release below the minimum.
fn nvidia_notice(
    card: NvidiaDriverUpdate,
    errno: i32,
    newest_driver: Option<u32>,
) -> Option<NvidiaDriverUpdate> {
    match (card, errno) {
        (NvidiaDriverUpdate::Unsupported, libc::ENOSYS | libc::EPERM) => Some(card),
        (_, libc::ENOSYS) if newest_driver.is_some_and(|driver| driver < NVENC_MIN_RELEASE) => {
            Some(card)
        }
        _ => None,
    }
}

/// Read the adapters at the individual FFmpeg open error, before a
/// pixel-format retry can stall. Each read replaces the previous notice.
/// A cached failure or a reopen that only tries the fallback keeps the last
/// assessment even if a card changes. The GUI's Restart clears the cache
/// so the next NVENC open can reassess the adapters.
fn note_nvidia_driver(
    publisher: Publisher,
    encoder_name: &str,
    error: ffmpeg_next::Error,
    read_adapters: impl FnOnce() -> Vec<NvidiaAdapter>,
) {
    let ffmpeg_next::Error::Other { errno } = error else {
        return;
    };
    if !encoder_name.ends_with("_nvenc") || !matches!(errno, libc::ENOSYS | libc::EPERM) {
        return;
    }
    let adapters = read_adapters();
    let newest_driver = adapters
        .iter()
        .filter_map(|adapter| adapter.driver_version.map(nvidia_release))
        .max();
    let notice = nvidia_notice(nvidia_card(&adapters), errno, newest_driver);
    let Some(previous) =
        publisher.publish(|stats| std::mem::replace(&mut stats.nvidia_driver_notice, notice))
    else {
        return;
    };
    let Some(notice) = notice.filter(|&notice| Some(notice) != previous) else {
        return;
    };
    match (notice, newest_driver) {
        (NvidiaDriverUpdate::Unsupported, _) => {
            warn!("The NVIDIA graphics card is too old to encode video");
        }
        (notice, Some(driver)) => {
            let message = if notice == NvidiaDriverUpdate::Supported {
                "Update the NVIDIA driver to enable hardware encoding"
            } else {
                "Updating the NVIDIA driver may enable hardware encoding if the graphics card supports it"
            };
            warn!(
                driver = %format!("{}.{:02}", driver / 100, driver % 100),
                minimum = NVENC_MIN_DRIVER,
                "{message}"
            );
        }
        _ => {}
    }
}

/// Remember a hardware refusal at one encoded size and frame rate until
/// Restart. A card that refuses 120 fps may still take 60. Bitrate changes
/// with the connection, so keeping it out of the key avoids repeating FFmpeg
/// errors at every adjustment on a PC with an unsupported driver. A stalled
/// driver has not answered yet, so its open is never recorded as a refusal.
#[derive(Default)]
pub(crate) struct LaunchFailures {
    /// Encoder, encoded size and frame rate.
    opens: Vec<(String, (u32, u32), u32)>,
    /// AMD and Intel cards whose encoder failed to open: the fallback
    /// notice asks for their driver update.
    vendors: Vec<GpuVendor>,
    /// Times this was forgotten. A pipeline from before the last one adds
    /// nothing: the user may have updated the driver since.
    resets: u64,
}

static LAUNCH_FAILURES: parking_lot::Mutex<LaunchFailures> =
    parking_lot::Mutex::new(LaunchFailures {
        opens: Vec::new(),
        vendors: Vec::new(),
        resets: 0,
    });

impl LaunchFailures {
    /// Why `encoder` is not opened at `size` and `fps`: it failed there this
    /// launch.
    fn earlier(&self, encoder: &str, size: (u32, u32), fps: u32) -> Option<String> {
        self.opens
            .iter()
            .any(|(name, at, rate)| name == encoder && (*at, *rate) == (size, fps))
            .then(|| {
                format!(
                    "{encoder} failed to open at {}x{} and {fps} fps earlier in this launch; not tried again until Restart",
                    size.0, size.1
                )
            })
    }

    /// Whether an encoder named with `suffix` failed this launch.
    fn any(&self, suffix: &str) -> bool {
        self.opens.iter().any(|(name, ..)| name.ends_with(suffix))
    }

    /// `encoder` failed to open at `size` and `fps`, for a reason of its own.
    fn failed(&mut self, encoder: &str, size: (u32, u32), fps: u32) {
        if self.earlier(encoder, size, fps).is_none() {
            self.opens.push((encoder.to_string(), size, fps));
        }
    }
}

fn is_hardware_encoder(encoder_name: &str) -> bool {
    ["_nvenc", "_amf", "_qsv", "_vaapi"]
        .iter()
        .any(|suffix| encoder_name.ends_with(suffix))
}

/// The encoders that run on the processor.
fn is_software_encoder(encoder_name: &str) -> bool {
    matches!(encoder_name, "libx264" | "libx265")
}

/// Forget this launch's failed opens and their driver notes, so the next
/// pipeline tries every encoder again: the user clicked Restart, maybe
/// after a driver update.
pub fn forget_launch_failures() {
    let forgotten = {
        let mut failures = LAUNCH_FAILURES.lock();
        let resets = failures.resets + 1;
        std::mem::replace(
            &mut *failures,
            LaunchFailures {
                resets,
                ..Default::default()
            },
        )
    };
    nvenc::DIRECT3D.forget();
    amf::CARDS.forget();
    if !forgotten.opens.is_empty() {
        info!(
            encoders = forgotten.opens.len(),
            "Trying the encoders that failed to open again"
        );
    }
}

/// Opens a session as [`EncoderState::new`] does, unless `encoder_name`
/// failed to open at this size and frame rate earlier in this launch, and
/// remembers a hardware encoder's own failure in `failures` (see
/// [`note_open_failure`]).
#[allow(clippy::too_many_arguments)]
fn open_session(
    publisher: Publisher,
    (failures, resets): (&parking_lot::Mutex<LaunchFailures>, u64),
    encoder_name: &str,
    capture_width: u32,
    capture_height: u32,
    bitrate_bps: u32,
    target_fps: u32,
    input_mode: &mut EncoderInput,
    opening: Opening,
    progress: &mut dyn FnMut(),
) -> Result<EncoderState, Box<dyn std::error::Error + Send + Sync>> {
    let size = encoded_size(capture_width, capture_height);
    if let Some(why) = failures.lock().earlier(encoder_name, size, target_fps) {
        return Err(why.into());
    }
    let opened = EncoderState::new(
        publisher,
        encoder_name,
        capture_width,
        capture_height,
        bitrate_bps,
        target_fps,
        input_mode,
        opening,
        progress,
    );
    // A card at its session limit can still open at this size once the
    // preceding session is gone. Only remember the result of that try.
    if matches!(opening, Opening::Replacing(_)) {
        return opened;
    }
    if let Err(error) = &opened {
        note_open_failure(
            publisher,
            (failures, resets),
            encoder_name,
            size,
            target_fps,
            error.as_ref(),
            crate::gpu::vendors_present,
        );
    }
    opened
}

/// Remembers a hardware encoder's own failure to open at `size` and `fps`, and
/// shows its driver note on the home page. Not once the pipeline is over, nor
/// when the failures were forgotten since it started (`resets`): the next
/// pipeline tries every encoder for itself.
fn note_open_failure(
    publisher: Publisher,
    (failures, resets): (&parking_lot::Mutex<LaunchFailures>, u64),
    encoder_name: &str,
    size: (u32, u32),
    fps: u32,
    error: &(dyn std::error::Error + Send + Sync + 'static),
    vendors_present: impl FnOnce() -> Option<Vec<GpuVendor>>,
) {
    if is_open_stall(error) || !is_hardware_encoder(encoder_name) {
        return;
    }
    let vendor = if encoder_name.ends_with("_amf") {
        Some(GpuVendor::Amd)
    } else if encoder_name.ends_with("_qsv") {
        Some(GpuVendor::Intel)
    } else {
        None
    };
    // Remembered before the cards are listed: that can outlast the pipeline,
    // and the next one would repeat this open.
    {
        let mut failures = failures.lock();
        let remembered = publisher.publish(|_| {
            let current = failures.resets == resets;
            if current {
                failures.failed(encoder_name, size, fps);
            }
            current
        });
        if remembered != Some(true) {
            return;
        }
    }
    // A card refuses a size like this whatever its driver.
    if exceeds_h264_hardware(size) {
        return;
    }
    // Listing the cards can stall in DXGI, and a new pipeline locks
    // `failures` as it starts: no lock is held meanwhile.
    let Some(vendor) = vendor
        .filter(|vendor| !failures.lock().vendors.contains(vendor))
        .filter(|vendor| vendors_present().is_some_and(|present| present.contains(vendor)))
    else {
        return;
    };
    let noted = {
        let mut failures = failures.lock();
        publisher.publish(|stats| {
            let news = failures.resets == resets && !failures.vendors.contains(&vendor);
            if news {
                failures.vendors.push(vendor);
                stats.driver_update_vendors.clone_from(&failures.vendors);
            }
            news
        })
    };
    if noted == Some(true) {
        warn!(
            %vendor,
            encoder = encoder_name,
            "The graphics driver could not start video encoding on this card; video is encoded on the processor unless another graphics card can, and updating the driver may enable hardware encoding"
        );
    }
}

/// An encoder open that its time limit gave up on, or refused while an
/// earlier one was stuck. The driver did not answer in time, which says
/// nothing about whether the encoder works.
#[derive(Debug)]
struct OpenStalled(String);

impl std::fmt::Display for OpenStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OpenStalled {}

/// An open given up on or refused, or one still going on in the background:
/// neither says the encoder does not work.
fn is_open_stall(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error.downcast_ref::<OpenStalled>().is_some() || is_still_opening(error)
}

/// Opens at the pixel format `input` picks from `supported`. When nothing
/// was picked and an NVIDIA encoder's BGRA open fails, YUV420 is tried at
/// once, and `input` keeps it for this pipeline's later opens, as a failed
/// encoder stays failed. A stalled open is not a failure of BGRA, and is
/// not tried again here.
fn open_at_input<T>(
    input: &mut EncoderInput,
    encoder_name: &str,
    supported: &[ffmpeg_next::format::Pixel],
    mut open: impl FnMut(
        ffmpeg_next::format::Pixel,
    ) -> Result<T, Box<dyn std::error::Error + Send + Sync>>,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
    let pixel_format = select_input(*input, encoder_name, supported)?;
    match open(pixel_format) {
        Err(error)
            if input::retries_as_yuv(*input, pixel_format) && !is_open_stall(error.as_ref()) =>
        {
            warn!(
                encoder = encoder_name,
                %error,
                "Encoder did not open with BGRA input; using YUV420 for this stream"
            );
            *input = EncoderInput::Yuv420;
            open(select_input(*input, encoder_name, supported)?)
        }
        result => result,
    }
}

/// A reopen, for its log line and for what follows if it fails.
struct Reopening {
    encoder: String,
    /// The bitrate of the session it replaces.
    from: u32,
    /// The session that streams until it opens.
    current: String,
    reason: &'static str,
    keyframe: bool,
    bitrate: u32,
    fps: u32,
    /// The pipeline's first open, which went on past its first picture's
    /// wait (see [`FIRST_PICTURE_WAIT`]).
    first: bool,
    in_background: bool,
}

/// An open going on in the background, and the reopen it makes once it
/// returns.
struct Behind {
    open: BackgroundOpen,
    reopen: Reopening,
}

impl Behind {
    /// The pipeline's first open of `open`'s encoder, while libx264 streams
    /// at `bitrate`.
    fn first(open: BackgroundOpen, bitrate: u32) -> Self {
        let reopen = Reopening {
            encoder: open.encoder().to_string(),
            from: bitrate,
            current: "libx264".to_string(),
            reason: "recovery",
            keyframe: false,
            bitrate: open.args.bitrate_bps,
            fps: open.args.target_fps,
            first: true,
            in_background: true,
        };
        Self { open, reopen }
    }
}

/// How long after a stalled open each new try of the preferred encoder
/// waits, at the earliest: at most three tries a pipeline generation.
const STALL_RETRY_WAITS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(8),
    Duration::from_secs(30),
];

/// The preferred encoder, owed after an open of it stalled. A stall is the
/// driver's, not the encoder's, so it must not cost a PC its hardware
/// encoder or HEVC for the rest of the pipeline: the stream goes on with
/// what opened instead (or the session already open), and once no stuck
/// open holds the lane (see [`crate::stall`]) the preferred encoder is tried
/// again through the reopen path, which keeps the current session if it
/// fails. A real open error keeps the fallback, as before.
#[derive(Default)]
struct StallRecovery {
    /// Set while the preferred encoder is owed.
    owed: Option<Owed>,
    /// A reopen in the lane started while one is owed, and has not
    /// returned. If it stalls, it counts as a try.
    trying: bool,
    /// Tries that stalled this generation.
    tries: usize,
}

struct Owed {
    /// The encoder preferred when the open stalled.
    preferred: String,
    /// The encoder streaming instead.
    using: String,
    /// When `preferred` may be tried again, once the lane is clear.
    next_try: Instant,
}

impl StallRecovery {
    /// The encoder this frame runs on: `preferred`, unless a stall left the
    /// stream on another one and the next try of `preferred` is not due yet.
    /// It is due once its wait is over and `lane_clear` (no stuck open
    /// left). A new preference (HEVC off, an H.264-only client) is not held.
    fn encoder_for_frame(&mut self, preferred: &str, now: Instant, lane_clear: bool) -> String {
        let Some(owed) = self.owed.as_ref() else {
            return preferred.to_string();
        };
        if owed.preferred != preferred {
            // Already there: nothing is owed any more.
            if owed.using == preferred {
                self.owed = None;
            }
            return preferred.to_string();
        }
        if now >= owed.next_try && lane_clear {
            return preferred.to_string();
        }
        owed.using.clone()
    }

    /// A reopen of `encoder` starts. While an encoder is owed, one in the
    /// lane counts as a try if it stalls, whether it is the try or another
    /// reopen (a bitrate change on the session streaming meanwhile), so the
    /// lane sees at most three more stalls a generation.
    fn starting(&mut self, encoder: &str) {
        let Some(owed) = self.owed.as_ref() else {
            return;
        };
        if !takes_codec_lock(encoder) {
            return;
        }
        self.trying = true;
        if encoder == owed.preferred && encoder != owed.using {
            info!(
                preferred = encoder,
                using = %owed.using,
                attempt = self.tries + 1,
                "Trying the preferred encoder again after a stalled open"
            );
        }
    }

    /// `encoder` opened, with `preferred` this frame's preference. True when
    /// that brought the stream back to the preferred encoder.
    fn opened(&mut self, encoder: &str, preferred: &str) -> bool {
        self.trying = false;
        let Some(owed) = self.owed.as_mut() else {
            return false;
        };
        if encoder != preferred {
            owed.using = encoder.to_string();
            return false;
        }
        info!(
            encoder,
            attempts = self.tries,
            "Back on the preferred encoder after a stalled open"
        );
        self.owed = None;
        true
    }

    /// An open failed while `preferred` was this frame's preference, and
    /// `using` streams meanwhile. True when `preferred` will be tried again:
    /// after a stall, while tries are left. A real error is not tried again,
    /// and one in a try ends the recovery, as does a stall in the third.
    /// Then nothing is owed any more, and the caller records the failure as
    /// for any other.
    fn failed(&mut self, stalled: bool, preferred: &str, using: &str, now: Instant) -> bool {
        let tried = std::mem::take(&mut self.trying);
        if !stalled {
            if tried {
                warn!(
                    using,
                    attempts = self.tries,
                    "The preferred encoder failed to open after a stall; staying on the fallback for this pipeline"
                );
                self.end();
            }
            return false;
        }
        self.tries += usize::from(tried);
        let Some(wait) = STALL_RETRY_WAITS.get(self.tries) else {
            if self.owed.is_some() {
                warn!(
                    using,
                    attempts = self.tries,
                    "An encoder open stalled again; staying on the fallback for this pipeline"
                );
            }
            self.end();
            return false;
        };
        warn!(
            using,
            retry_in_ms = wait.as_millis() as u64,
            attempts = self.tries,
            "An encoder open stalled; streaming on the fallback until the preferred encoder can be tried again"
        );
        self.owed = Some(Owed {
            preferred: preferred.to_string(),
            using: using.to_string(),
            next_try: now + *wait,
        });
        true
    }

    /// The pipeline's first open of `preferred` had not returned when its
    /// first picture was due, and goes on in the background while `using`
    /// streams. If it opens, [`Self::opened`] ends the recovery. If it is
    /// given up on at its limit, the first try is due once the lane is
    /// clear, as after an open that stalled while the stream waited.
    fn outwaited(&mut self, preferred: &str, using: &str, now: Instant) {
        self.trying = false;
        self.owed = Some(Owed {
            preferred: preferred.to_string(),
            using: using.to_string(),
            next_try: now + STALL_RETRY_WAITS[0],
        });
    }

    /// No more tries this generation.
    fn end(&mut self) {
        self.owed = None;
        self.tries = STALL_RETRY_WAITS.len();
    }
}

/// Whether the open session reopens for this frame. `opened` and `wanted`
/// are encoder, bitrate and frame rate. A reopen that failed is not tried
/// again until one of them changes; an AMF keyframe reopen has its own rate
/// limit. Until a stuck open leaves the lane (`lane_clear`), a reopen in it
/// would only be refused, so it waits. That is all it waits for: a bitrate,
/// frame rate or keyframe reopen goes ahead as soon as the lane is clear,
/// whenever the next try of an owed encoder is due.
fn reopen_needed(
    opened: (&str, u32, u32),
    wanted: (&str, u32, u32),
    keyframe_reopen: bool,
    failed_reopen: Option<&(String, u32, u32)>,
    lane_clear: bool,
) -> bool {
    if !lane_clear && takes_codec_lock(wanted.0) {
        return false;
    }
    keyframe_reopen
        || (opened != wanted
            && failed_reopen
                .is_none_or(|(encoder, bitrate, fps)| (encoder.as_str(), *bitrate, *fps) != wanted))
}

/// How long after the session opened a bitrate decrease may wait, so that a
/// burst of decreases (slider moves, a ceiling clamp then an ABR step, an
/// ABR step just after an AMF keyframe reopen) reopens once.
const BITRATE_DECREASE_GAP: Duration = Duration::from_secs(1);

/// How long after a Quick Sync session opened a bitrate change alone may
/// wait, up or down, once Quick Sync refused to take one in place (see
/// [`takes_bitrate_in_place`]): each of its reopens freezes the picture
/// for about 0.6 s, and one PC in the field reopened 148 times.
const QSV_BITRATE_REOPEN_GAP: Duration = Duration::from_secs(5);

/// Paces reopens for a bitrate change alone. Hardware encoders (and
/// libx265) take a new bitrate only by reopening, and each reopen costs an
/// IDR and a visible stutter. A decrease takes effect at once, or 1 s after
/// the session opened if that is later, so the stream never overruns a
/// congested link more than 1 s longer than before, and a decrease right
/// after another reopen does not make a second one at once. An increase
/// takes effect at once, as do codec, frame rate, size, keyframe and
/// recovery reopens, and every reopen opens at the newest target. Quick
/// Sync, whose reopens are slowest, waits 5 s for either.
#[derive(Default)]
struct BitratePacer {
    /// When the open session opened, for any reason.
    opened_at: Option<Instant>,
}

impl BitratePacer {
    /// The bitrate this frame wants. `opened` and `wanted` are encoder,
    /// bitrate and frame rate. The newest target, unless only the bitrate
    /// differs, downwards, within 1 s of the session's open, or either way
    /// within 5 s of a Quick Sync session's: then the session's own.
    fn wanted(&self, opened: (&str, u32, u32), wanted: (&str, u32, u32), now: Instant) -> u32 {
        let gap = if opened.0.ends_with("_qsv") {
            QSV_BITRATE_REOPEN_GAP
        } else if wanted.1 < opened.1 {
            BITRATE_DECREASE_GAP
        } else {
            Duration::ZERO
        };
        let waits = (opened.0, opened.2) == (wanted.0, wanted.2)
            && wanted.1 != opened.1
            && self
                .opened_at
                .is_some_and(|at| now.duration_since(at) < gap);
        if waits {
            opened.1
        } else {
            wanted.1
        }
    }

    /// A session opened, at the newest target.
    fn opened(&mut self, now: Instant) {
        self.opened_at = Some(now);
    }
}

/// Why the open session reopens, for its log line: the first of these that
/// holds. `opened` and `wanted` are encoder and frame rate; `owed_try` is a
/// try of the encoder a stalled open left owed.
fn reopen_reason(
    opened: (&str, u32),
    wanted: (&str, u32),
    keyframe: bool,
    owed_try: bool,
) -> &'static str {
    if opened.0 != wanted.0 {
        if owed_try || is_hevc_encoder(opened.0) == is_hevc_encoder(wanted.0) {
            "recovery"
        } else {
            "codec"
        }
    } else if opened.1 != wanted.1 {
        "fps"
    } else if keyframe {
        "keyframe"
    } else {
        "bitrate"
    }
}

/// The first wait before an H.264 reopen that failed is tried again for a
/// client that cannot decode the HEVC session; each wait doubles, up to
/// [`UNDECODABLE_RETRY_MAX`].
const UNDECODABLE_RETRY_FIRST: Duration = Duration::from_secs(2);
const UNDECODABLE_RETRY_MAX: Duration = Duration::from_secs(8);

/// Tries again a reopen that failed while the open session's codec is one
/// the client cannot decode (HEVC to an H.264-only client). Such a client
/// has no picture, so the failure is never left to wait for an ABR step.
#[derive(Default)]
struct UndecodableRetry {
    /// When the failed reopen is tried again.
    due: Option<Instant>,
    /// The last wait; zero before the first.
    wait: Duration,
    tries: u32,
}

impl UndecodableRetry {
    /// Each frame, before the reopen decision. `undecodable`: the client
    /// cannot decode the open session's codec. Forgets `failed_reopen` once
    /// a try is due.
    fn frame(
        &mut self,
        undecodable: bool,
        failed_reopen: &mut Option<(String, u32, u32)>,
        now: Instant,
    ) {
        if !undecodable {
            *self = Self::default();
            return;
        }
        let Some((encoder, _, _)) = failed_reopen.as_ref() else {
            return;
        };
        match self.due {
            None => {
                self.wait = if self.wait.is_zero() {
                    UNDECODABLE_RETRY_FIRST
                } else {
                    (self.wait * 2).min(UNDECODABLE_RETRY_MAX)
                };
                self.due = Some(now + self.wait);
            }
            Some(due) if now >= due => {
                self.tries += 1;
                info!(
                    encoder = %encoder,
                    attempt = self.tries,
                    waited_ms = self.wait.as_millis() as u64,
                    "Trying the H.264 reopen again: the client cannot decode HEVC"
                );
                self.due = None;
                *failed_reopen = None;
            }
            Some(_) => {}
        }
    }
}

/// Forgets a failed reopen once what chose it changes: the codec negotiation
/// (`negotiated` is whether HEVC is wanted, and the client's session; a
/// toggle, or a new client, negotiates again) or the encoder this frame
/// wants (`desired`), as an encoder change always went ahead. Only a
/// bitrate or frame rate that failed stays suppressed for the same choice.
fn forget_failed_reopen(
    failed_reopen: &mut Option<(String, u32, u32)>,
    last_negotiated: &mut Option<(bool, Option<u32>)>,
    negotiated: (bool, Option<u32>),
    desired: &str,
) {
    let renegotiated = last_negotiated
        .replace(negotiated)
        .is_some_and(|last| last != negotiated);
    if renegotiated
        || failed_reopen
            .as_ref()
            .is_some_and(|(encoder, _, _)| encoder != desired)
    {
        *failed_reopen = None;
    }
}

/// A reopen to `desired` failed and is not tried again; `current` streams
/// on. A failed HEVC open turns HEVC off until the preference or the client
/// changes. Once nothing is owed (`recovering` is false), an H.264 session
/// left streaming becomes the pipeline's H.264 encoder, as after a real
/// error in the first open: that changes it only when a stall recovery
/// ended on a fallback.
fn give_up_reopen(
    desired: &str,
    current: &str,
    recovering: bool,
    encoder_name: &mut String,
    hevc_open_failed: &mut bool,
) {
    if is_hevc_encoder(desired) {
        *hevc_open_failed = true;
    }
    if !recovering && !is_hevc_encoder(current) && encoder_name != current {
        info!(
            from = %encoder_name,
            to = current,
            "Staying on the encoder that streams for this pipeline"
        );
        *encoder_name = current.to_string();
    }
}

/// The H.265 sibling of an H.264 encoder name, if one exists.
pub fn hevc_variant_of(h264_name: &str) -> Option<&'static str> {
    match h264_name {
        "h264_nvenc" => Some("hevc_nvenc"),
        "h264_amf" => Some("hevc_amf"),
        "h264_qsv" => Some("hevc_qsv"),
        "h264_vaapi" => Some("hevc_vaapi"),
        "h264_videotoolbox" => Some("hevc_videotoolbox"),
        "libx264" => Some("libx265"),
        _ => None,
    }
}

pub fn is_hevc_encoder(encoder_name: &str) -> bool {
    encoder_name.starts_with("hevc_") || encoder_name == "libx265"
}

/// The H.265 encoder to stream when HEVC is wanted: an H.265 encoder
/// itself (an override such as ETERNAL_ENCODER=hevc_nvenc), else the H.265
/// sibling of an H.264 one.
fn hevc_encoder_for(encoder_name: &str) -> Option<&str> {
    if is_hevc_encoder(encoder_name) {
        Some(encoder_name)
    } else {
        hevc_variant_of(encoder_name)
    }
}

/// True for encoders that cannot be asked for a keyframe on a given frame.
/// FFmpeg 7.1's AMF wrapper never reads `AVFrame::pict_type` (8.0 added that,
/// behind its `forced_idr` option), so AMF keeps encoding P-frames until its
/// own IDR period. Every new session starts with an IDR carrying its
/// parameter sets, so the encode loop reopens AMF to honour a request.
pub fn ignores_forced_keyframes(encoder_name: &str) -> bool {
    matches!(encoder_name, "h264_amf" | "hevc_amf")
}

/// True for encoders that can keep a frame until they are given the next.
/// FFmpeg 7.1's AMF wrapper asks AMF for output only when it submits a frame.
/// Some cards and rates still need that nonblocking mode. On a still desktop a new
/// viewer's opening keyframe sat inside AMF until capture's next picture,
/// the 750 ms keepalive: AMD PCs were slow on 39-56% of reconnects.
pub fn holds_last_frame(encoder_name: &str) -> bool {
    matches!(encoder_name, "h264_amf" | "hevc_amf")
}

/// The shortest wait for capture's next picture before an encoder that
/// [holds its last frame](holds_last_frame) is given the last picture again,
/// to bring out a session's first keyframe: longer than AMF takes to encode
/// one. See [`keyframe_flush_wait`].
const KEYFRAME_FLUSH_WAIT: Duration = Duration::from_millis(20);

/// A gap between capture's real pictures shorter than this is the desktop's
/// pace while it moves; a longer one is an idle spell, which says nothing
/// about the pace (capture resends a still picture after 100 ms for a
/// keyframe request, else at its 750 ms keepalive).
const MOVING_GAP: Duration = Duration::from_millis(100);
/// After an idle spell this long, the pace seen before it is forgotten.
const PACE_FORGOTTEN: Duration = Duration::from_secs(10);

/// How long the encode loop waits for capture's next picture, after encoding
/// `cached` (see [`RawFrame::cached`]), before it gives that picture again.
/// After a cached picture of a still desktop no picture is due, so the
/// shortest wait brings the keyframe out soonest. After a real one, a frame
/// and a half: of the target rate, or of capture's pace while the desktop
/// moves (`pace`) when that is slower, as for a 50 Hz display streamed at
/// 60 fps or 30 fps content. A flat 20 ms gave those pictures to AMF twice.
fn keyframe_flush_wait(target_fps: u32, cached: bool, pace: Option<Duration>) -> Duration {
    if cached {
        return KEYFRAME_FLUSH_WAIT;
    }
    let frame = crate::capture::frame_budget_for(target_fps).max(pace.unwrap_or_default());
    (frame * 3 / 2).max(KEYFRAME_FLUSH_WAIT)
}

/// The pace of capture's real pictures, measured only between real pictures
/// and kept across idle spells: motion that resumes keeps its pace.
#[derive(Default)]
struct CaptureCadence {
    last: Option<Instant>,
    gaps: std::collections::VecDeque<Duration>,
}

impl CaptureCadence {
    const KEPT: usize = 8;

    /// A picture from capture (not one given again).
    fn captured(&mut self, at: Instant, cached: bool) {
        if cached {
            return;
        }
        if let Some(last) = self.last.replace(at) {
            let gap = at.saturating_duration_since(last);
            if gap < MOVING_GAP {
                if self.gaps.len() == Self::KEPT {
                    self.gaps.pop_front();
                }
                self.gaps.push_back(gap);
            } else if gap >= PACE_FORGOTTEN {
                self.gaps.clear();
            }
        }
    }

    /// The longest recent gap between real pictures while the desktop moved,
    /// if any were seen.
    fn pace(&self) -> Option<Duration> {
        self.gaps.iter().copied().max()
    }
}

/// How long after the keyframe went in the last picture is given again,
/// before the keyframe is left to capture's next picture: an AMD driver can
/// take a few hundred ms to encode a fresh session's first frame, and
/// capture's keepalive follows at 750 ms.
const KEYFRAME_FLUSH_FOR: Duration = Duration::from_millis(500);

/// A session's first keyframe still inside an encoder that holds its last
/// frame, and the picture to give it again.
struct OwedKeyframe {
    /// The last picture encoded. It pins one of capture's few buffers.
    picture: Option<RawFrame>,
    /// When the picture stops being given again.
    until: Instant,
    /// How long to wait for capture's next picture first.
    wait: Duration,
    given: u32,
}

/// What the encode loop encodes next while a keyframe is owed.
enum Next {
    Frame(RawFrame),
    /// The last picture, given again.
    Again(RawFrame),
    Closed,
    /// The deadline passed: capture's next picture brings the keyframe out.
    GaveUp,
}

impl OwedKeyframe {
    fn until(until: Instant) -> Self {
        Self {
            picture: None,
            until,
            wait: KEYFRAME_FLUSH_WAIT,
            given: 0,
        }
    }

    /// What is owed after a frame was submitted at `submitted`: nothing once
    /// the keyframe came out or the encoder holds no frame, else `picture`
    /// to give again after `wait`, until [`KEYFRAME_FLUSH_FOR`] after the
    /// first try.
    fn after_encode(
        owed: Option<Self>,
        picture: Option<RawFrame>,
        keyframe_out: bool,
        submitted: Instant,
        wait: Duration,
    ) -> Option<Self> {
        let picture = picture.filter(|_| !keyframe_out)?;
        let mut owed = owed.unwrap_or_else(|| Self::until(submitted + KEYFRAME_FLUSH_FOR));
        owed.picture = Some(picture);
        owed.wait = wait;
        Some(owed)
    }

    /// Capture's next picture if one arrives within the wait, else the last
    /// picture again, until the deadline.
    fn next(&mut self, frames: &FrameSlot) -> Next {
        let wait = self
            .wait
            .min(self.until.saturating_duration_since(Instant::now()));
        match frames.take_within(wait, &mut self.picture) {
            Taken::Frame(frame) => Next::Frame(frame),
            Taken::Closed => Next::Closed,
            Taken::Nothing => match self.picture.take() {
                Some(picture) if Instant::now() < self.until => {
                    self.given += 1;
                    debug!(
                        frame = picture.frame_number,
                        given = self.given,
                        "Giving the encoder its last picture again to bring out the keyframe"
                    );
                    Next::Again(picture)
                }
                _ => Next::GaveUp,
            },
        }
    }
}

/// Whether a pending keyframe request needs a session reopen: the encoder
/// ignores per-frame requests, the session has already sent its opening IDR,
/// and the last such reopen is older than the client's own request limit.
fn reopen_for_keyframe(
    encoder_name: &str,
    frames_submitted: u64,
    since_last_reopen: Option<std::time::Duration>,
) -> bool {
    ignores_forced_keyframes(encoder_name)
        && frames_submitted > 0
        && since_last_reopen.is_none_or(|elapsed| {
            elapsed >= crate::transport::session::KEYFRAME_REQUEST_MIN_INTERVAL
        })
}

/// AMF can satisfy a request only on a fresh session's first frame. Keep it
/// pending while a reopen is rate limited or has failed.
fn take_keyframe_request(pending: &mut bool, encoder_name: &str, frames_submitted: u64) -> bool {
    if ignores_forced_keyframes(encoder_name) && frames_submitted > 0 {
        return false;
    }
    std::mem::take(pending)
}

fn codec_display_name_for(encoder_name: &str) -> &str {
    match encoder_name {
        "h264_nvenc" => "H.264 (NVENC)",
        "h264_amf" => "H.264 (AMF)",
        "h264_qsv" => "H.264 (QSV)",
        "h264_vaapi" => "H.264 (VA-API)",
        "h264_videotoolbox" => "H.264 (VideoToolbox)",
        "libx264" => "H.264 (x264)",
        "hevc_nvenc" => "HEVC (NVENC)",
        "hevc_amf" => "HEVC (AMF)",
        "hevc_qsv" => "HEVC (QSV)",
        "hevc_vaapi" => "HEVC (VA-API)",
        "hevc_videotoolbox" => "HEVC (VideoToolbox)",
        "libx265" => "HEVC (x265)",
        other => other,
    }
}

/// Records the starting encoder's settings while its pipeline is live.
fn note_encoder_starting(
    publisher: Publisher,
    encoder_name: &str,
    codec_display_name: &str,
    overridden: bool,
    detection_stalled: bool,
) {
    let failures = LAUNCH_FAILURES.lock();
    publisher.publish(|stats| {
        stats.set_codec_name(codec_display_name);
        stats.encoder_override = if overridden {
            encoder_name.to_string()
        } else {
            String::new()
        };
        stats.active_encoder.clear();
        // A software override is a choice. A stalled detection is a fallback
        // from the start.
        stats.set_software_fallback(detection_stalled);
        stats.gpu_detection_stalled = detection_stalled;
        // A driver note stays while the failure that gave it is remembered,
        // as that encoder is not tried again to give it anew.
        if !failures.any("_nvenc") {
            stats.nvidia_driver_notice = None;
        }
        stats.driver_update_vendors.clone_from(&failures.vendors);
    });
}

/// Why the processor encodes on a PC that has a graphics card for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnProcessor {
    /// The card's encoder failed.
    StandsIn,
    /// The screen is too large for the card, which encodes any other.
    ForTheSize,
}

/// Reports a running pipeline's encoder on the wire and in the GUI, with
/// whether it is the processor standing in for a graphics card, and
/// remembers which adapter to wake when an iPad browses for hosts. Returns
/// whether the pipeline accepted the open. Only an accepted encoder may
/// send video.
pub(crate) fn note_encoder_opened(
    publisher: Publisher,
    encoder_name: &str,
    fps: u32,
    gpu: &GpuInfo,
    on_processor: Option<OnProcessor>,
) -> bool {
    let shared = publisher.shared;
    let software_fallback = on_processor == Some(OnProcessor::StandsIn);
    let codec = if is_hevc_encoder(encoder_name) {
        eternal_wire::v2::control::CODEC_HEVC
    } else {
        eternal_wire::v2::control::CODEC_H264
    };
    let mut wake_adapter = shared.wake_adapter.lock();
    let accepted = publisher.publish(|stats| {
        if !stats.note_encoder_opened(encoder_name) {
            return false;
        }
        *wake_adapter = crate::gpu_wake::wake_adapter_for(encoder_name, gpu);
        shared.active_codec.store(codec, Ordering::SeqCst);
        // What the processor does with a screen too large for the card says
        // nothing about the second screen, which is smaller.
        if on_processor != Some(OnProcessor::ForTheSize) {
            shared
                .sharp_text
                .encoder_opened(encoder_name, fps, software_fallback, Instant::now());
        }
        stats.set_software_fallback(software_fallback);
        stats.set_codec_name(codec_display_name_for(encoder_name));
        true
    });
    accepted == Some(true)
}

/// The level to declare for H.264 from AMF, which doesn't work it out by
/// itself. It must cover the size and the rate, or strict decoders (Apple
/// VideoToolbox) can refuse the stream. A level that is higher than needed is
/// harmless, so 5.1 is the least. Limits from H.264 table A-1. AMF writes 5.0
/// when asked for one above 5.2 (measured), so 5.2 is the most, also where a
/// large size at 120 needs 6.0.
fn h264_level(width: u32, height: u32, fps: u32) -> &'static str {
    let blocks = u64::from(width.div_ceil(16)) * u64::from(height.div_ceil(16));
    if blocks <= 36_864 && blocks * u64::from(fps) <= 983_040 {
        "5.1"
    } else {
        "5.2"
    }
}

fn encoder_options(encoder_name: &str) -> ffmpeg_next::Dictionary<'_> {
    let mut opts = ffmpeg_next::Dictionary::new();
    match encoder_name {
        "h264_nvenc" => {
            opts.set("preset", "p1");
            opts.set("tune", "ll");
            opts.set("profile", "baseline");
            opts.set("zerolatency", "1");
            opts.set("rc", "cbr");
            set_nvenc_keyframe_options(&mut opts);
        }
        "h264_amf" => {
            opts.set("usage", "lowlatency");
            opts.set("latency", "1");
            opts.set("quality", "speed");
            opts.set("profile", "constrained_baseline");
            // The level depends on the size and the rate: [`h264_level`], set by the open.
            opts.set("coder", "cavlc");
            // No AUD (NAL 9): the iPad decoder strips AUDs before submitting to VideoToolbox,
            // so emitting them only wastes bytes. One FramePacket == one access unit, so the
            // receiver doesn't need AUDs for access-unit boundary detection.
            opts.set("aud", "0");
            // Emit SPS/PPS inline alongside each IDR; the host also prepends cached parameter
            // sets on every IDR in normalize_h264_payload as a belt-and-suspenders measure.
            opts.set("header_spacing", "1");
            opts.set("rc", "cbr");
            // IDR cadence is driven by encoder.set_gop(30) (mapped to AMF's IDR period). The
            // AMF_FORCED_INTRA_PERIOD safety net forces an I-frame every 30 frames in case the
            // wrapper doesn't honour gop in low-latency mode. Verify on-device via the AMF
            // packet logs that forced/periodic keyframes carry NAL 5 + SPS/PPS, not bare I.
        }
        "h264_qsv" => {
            opts.set("preset", "veryfast");
            opts.set("profile", "baseline");
            opts.set("look_ahead", "0");
            // Like NVENC, QSV makes a requested keyframe a plain I-frame.
            opts.set("forced_idr", "1");
            // Quick Sync queues 4 frames by default. On a still desktop the
            // keepalive sends a frame every 750 ms, so the last change would
            // reach the iPad 3 s late. Laptops moved onto their Intel iGPU
            // encode here when NVENC can't open.
            opts.set("async_depth", "1");
        }
        "h264_vaapi" | "hevc_vaapi" => {
            opts.set("async_depth", "1");
            opts.set("idr_interval", "0");
            if encoder_name == "h264_vaapi" {
                opts.set("profile", "constrained_baseline");
            }
        }
        "libx264" => {
            opts.set("preset", "ultrafast");
            opts.set("tune", "zerolatency");
            opts.set("profile", "baseline");
        }
        // HEVC siblings. Every keyframe must be decodable by a mid-stream
        // joiner, so ask each encoder to repeat VPS/SPS/PPS in-band; the
        // encode loop also prepends Annex B extradata as a safety net.
        "hevc_nvenc" => {
            opts.set("preset", "p1");
            opts.set("tune", "ll");
            opts.set("zerolatency", "1");
            opts.set("rc", "cbr");
            set_nvenc_keyframe_options(&mut opts);
        }
        "hevc_amf" => {
            opts.set("usage", "lowlatency");
            opts.set("latency", "1");
            opts.set("quality", "speed");
            opts.set("rc", "cbr");
            opts.set("aud", "0");
            // AMF HEVC's equivalent of h264_amf's header_spacing.
            opts.set("header_insertion_mode", "idr");
        }
        "hevc_qsv" => {
            opts.set("preset", "veryfast");
            opts.set("forced_idr", "1");
            opts.set("async_depth", "1");
        }
        "hevc_videotoolbox" => {
            opts.set("realtime", "1");
        }
        "libx265" => {
            opts.set("preset", "ultrafast");
            opts.set("tune", "zerolatency");
            opts.set("x265-params", "repeat-headers=1:log-level=error");
        }
        _ => {
            opts.set("profile", "baseline");
        }
    }
    opts
}

/// A new viewer, or one back within the second screen's grace period, can
/// start only from an IDR. NVENC made a requested keyframe a plain I-frame,
/// which the transport never starts a session from, so the viewer waited
/// for the GOP's next IDR: up to 0.5 s at 60 fps, but up to 22 s on a static
/// second screen resent at 1.3 fps, past the iPad's 10 s. NVENC also held
/// each frame back two frames, another 1.5 s at that rate; without the delay
/// it returns each frame as it is encoded.
fn set_nvenc_keyframe_options(opts: &mut ffmpeg_next::Dictionary<'_>) {
    opts.set("forced-idr", "1");
    opts.set("delay", "0");
}

fn prepare_frame_for_encode(
    frame: &mut ffmpeg_next::frame::Video,
    frame_number: u64,
    encoder_name: &str,
    frames_since_last_idr: &mut u64,
    force_next_idr: bool,
) -> bool {
    let is_amf = is_amf_encoder(encoder_name);
    // Force the next encoded frame to be an IDR whenever the transport flagged a
    // re-handshake. Applies to all encoders so any reconnect recovers within 1 frame.
    let force_hit = force_next_idr;
    // AMF needs an explicit periodic IDR to keep VideoToolbox in sync; other encoders
    // already produce a healthy keyframe cadence on their own.
    let period_hit = is_amf && *frames_since_last_idr >= AMF_FORCED_INTRA_PERIOD;
    let request_intra = period_hit || force_hit;

    frame.set_kind(if request_intra {
        ffmpeg_next::util::picture::Type::I
    } else {
        ffmpeg_next::util::picture::Type::None
    });

    unsafe {
        (*frame.as_mut_ptr()).key_frame = if request_intra { 1 } else { 0 };
    }

    if request_intra {
        *frames_since_last_idr = 0;
        let reason = if force_hit {
            "force_next_idr"
        } else {
            "period"
        };
        // The period runs all stream long, and FFmpeg 7.1's AMF ignores it
        // (see `ignores_forced_keyframes`): debug only.
        if !force_hit {
            debug!(
                encoder = encoder_name,
                frame = frame_number,
                period = AMF_FORCED_INTRA_PERIOD,
                reason,
                "[AMF] Forced IDR"
            );
        } else if is_amf {
            info!(
                encoder = encoder_name,
                frame = frame_number,
                period = AMF_FORCED_INTRA_PERIOD,
                reason,
                "[AMF] Forced IDR"
            );
        } else {
            info!(
                encoder = encoder_name,
                frame = frame_number,
                reason,
                "[encoder] Forced IDR"
            );
        }
    } else if is_amf {
        *frames_since_last_idr += 1;
    }

    request_intra
}

/// Check if an ffmpeg error is EAGAIN (no output available yet).
fn is_eagain(e: &ffmpeg_next::Error) -> bool {
    matches!(e, ffmpeg_next::Error::Other { errno } if *errno == libc::EAGAIN)
}

// The existing H.264 diagnostics remain unchanged. HEVC uses its own bounded,
// opt-in file so the hardware campaign can validate the actual AMF bitstream.
struct HevcBitstreamCapture {
    file: Option<File>,
    packets: u64,
}

impl HevcBitstreamCapture {
    fn for_encoder(name: &str) -> Option<Self> {
        Self::open_for_encoder(
            name,
            std::env::var("ETERNAL_AMF_DIAG").is_ok_and(|v| v.trim() == "1"),
            diagnostic_dir().join("amf-first-120-packets.hevc"),
        )
    }

    fn open_for_encoder(name: &str, enabled: bool, path: PathBuf) -> Option<Self> {
        if name != "hevc_amf" || !enabled {
            return None;
        }
        let opened = fs::create_dir_all(path.parent().unwrap()).and_then(|()| File::create(&path));
        match opened {
            Ok(file) => {
                info!(path = %path.display(), "Capturing AMF HEVC packets for diagnostics");
                Some(Self {
                    file: Some(file),
                    packets: 0,
                })
            }
            Err(error) => {
                warn!(%error, "Could not create opt-in HEVC diagnostic capture");
                None
            }
        }
    }

    fn observe(&mut self, bytes: &[u8], keyframe: bool) -> std::io::Result<()> {
        if self.packets == 0 && !keyframe {
            return Ok(());
        }
        if let Some(file) = self.file.as_mut() {
            file.write_all(bytes)?;
            self.packets += 1;
            if self.packets == AMF_CAPTURE_PACKET_LIMIT {
                file.flush()?;
                self.file = None;
                info!(
                    packets = self.packets,
                    "AMF HEVC diagnostic capture complete"
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod hevc_capture_tests {
    use super::*;

    #[test]
    fn opted_in_hevc_amf_creates_capture_and_other_encoders_do_not() {
        let path = std::env::temp_dir().join(format!("em-hevc-select-{}.bin", std::process::id()));
        for (name, enabled) in [
            ("hevc_amf", false),
            ("h264_amf", true),
            ("hevc_nvenc", true),
        ] {
            assert!(HevcBitstreamCapture::open_for_encoder(name, enabled, path.clone()).is_none());
            assert!(!path.exists());
        }
        let mut capture = HevcBitstreamCapture::open_for_encoder("hevc_amf", true, path.clone())
            .expect("opted-in AMD HEVC must create its diagnostic capture");
        capture.observe(&[1, 2, 3], true).unwrap();
        drop(capture);
        assert_eq!(fs::read(&path).unwrap(), [1, 2, 3]);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn capture_starts_at_a_keyframe_and_closes_at_the_packet_limit() {
        let path = std::env::temp_dir().join(format!("em-hevc-capture-{}.bin", std::process::id()));
        let mut capture = HevcBitstreamCapture {
            file: Some(File::create(&path).unwrap()),
            packets: 0,
        };
        capture.observe(&[99], false).unwrap();
        capture.observe(&[1], true).unwrap();
        for _ in 1..AMF_CAPTURE_PACKET_LIMIT {
            capture.observe(&[2], false).unwrap();
        }
        capture.observe(&[3], true).unwrap();
        assert!(capture.file.is_none());
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(bytes.len(), AMF_CAPTURE_PACKET_LIMIT as usize);
        assert_eq!(bytes[0], 1);
        assert!(bytes[1..].iter().all(|&byte| byte == 2));
    }
}

struct AmfBitstreamDiagnostics {
    capture_path: PathBuf,
    capture_file: Option<File>,
    total_packets: u64,
    captured_packets: u64,
    seen_random_access: bool,
    seen_idr: bool,
    warned_missing_random_access: bool,
    validation_complete: bool,
}

impl AmfBitstreamDiagnostics {
    fn new(encoder_name: &str) -> Option<Self> {
        if !is_amf_encoder(encoder_name) {
            return None;
        }
        // Opt-in only: the capture writes every packet to disk and used to
        // stall the encode thread for seconds on the ffmpeg.exe validation.
        if !std::env::var("ETERNAL_AMF_DIAG").is_ok_and(|v| v.trim() == "1") {
            return None;
        }

        let capture_path = diagnostic_capture_path();
        if let Some(parent) = capture_path.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                warn!(
                    encoder = encoder_name,
                    path = %capture_path.display(),
                    error = %error,
                    "Failed to create AMF diagnostic directory"
                );
            }
        }

        let capture_file = match File::create(&capture_path) {
            Ok(file) => {
                info!(
                    encoder = encoder_name,
                    path = %capture_path.display(),
                    packet_limit = AMF_CAPTURE_PACKET_LIMIT,
                    "Capturing normalized AMF packets for diagnostics"
                );
                Some(file)
            }
            Err(error) => {
                warn!(
                    encoder = encoder_name,
                    path = %capture_path.display(),
                    error = %error,
                    "Failed to create AMF diagnostic capture file"
                );
                None
            }
        };

        Some(Self {
            capture_path,
            capture_file,
            total_packets: 0,
            captured_packets: 0,
            seen_random_access: false,
            seen_idr: false,
            warned_missing_random_access: false,
            validation_complete: false,
        })
    }

    fn observe_packet(
        &mut self,
        normalized_packet: &[u8],
        sequence: u64,
        packet_is_key: bool,
        is_keyframe: bool,
    ) {
        self.total_packets += 1;
        let contains_idr = contains_nal_type(normalized_packet, 5);
        if is_keyframe && !self.seen_random_access {
            self.seen_random_access = true;
            info!(
                sequence,
                packet_index = self.total_packets,
                packet_is_key,
                contains_idr,
                "Observed first AMF random-access access unit after normalization"
            );
        }
        if contains_idr && !self.seen_idr {
            self.seen_idr = true;
            info!(
                sequence,
                packet_index = self.total_packets,
                packet_is_key,
                is_keyframe,
                "Observed first AMF IDR after normalization"
            );
        }

        if !self.seen_random_access
            && !self.warned_missing_random_access
            && self.total_packets >= AMF_IDR_WARNING_PACKET
        {
            warn!(
                packet_index = self.total_packets,
                sequence,
                capture_path = %self.capture_path.display(),
                "AMF has not emitted any random-access access unit by packet 60; decoder startup may still fail"
            );
            self.warned_missing_random_access = true;
        }

        if self.captured_packets < AMF_CAPTURE_PACKET_LIMIT {
            if let Some(file) = self.capture_file.as_mut() {
                if let Err(error) = file.write_all(normalized_packet) {
                    warn!(
                        path = %self.capture_path.display(),
                        error = %error,
                        "Failed to append normalized AMF packet to diagnostic capture"
                    );
                    self.capture_file = None;
                }
            }

            self.captured_packets += 1;
            if self.captured_packets == AMF_CAPTURE_PACKET_LIMIT {
                if let Some(file) = self.capture_file.as_mut() {
                    if let Err(error) = file.flush() {
                        warn!(
                            path = %self.capture_path.display(),
                            error = %error,
                            "Failed to flush AMF diagnostic capture file"
                        );
                    }
                }
                self.capture_file = None;
                // Never on the encode thread: the ffmpeg.exe round trip takes
                // seconds and used to freeze the stream mid-session.
                let capture_path = self.capture_path.clone();
                std::thread::spawn(move || validate_capture_with_ffmpeg(&capture_path));
                self.validation_complete = true;
            }
        }
    }
}

fn validate_capture_with_ffmpeg(capture_path: &std::path::Path) {
    {
        let Some(ffmpeg_path) = find_ffmpeg_exe() else {
            warn!(
                path = %capture_path.display(),
                "AMF diagnostic capture completed but ffmpeg.exe was not found for software decode validation"
            );
            return;
        };

        let mut command = Command::new(&ffmpeg_path);
        command.args([
            "-hide_banner",
            "-v",
            "error",
            "-i",
            capture_path.to_string_lossy().as_ref(),
            "-f",
            "null",
            "-",
        ]);
        // ffmpeg.exe is a console program. The host has no console, so
        // without CREATE_NO_WINDOW Windows would open a console window for it.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        match command.output() {
            Ok(output) if output.status.success() => {
                info!(
                    capture = %capture_path.display(),
                    ffmpeg = %ffmpeg_path.display(),
                    "Local FFmpeg software decode of captured AMF bitstream succeeded"
                );
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                error!(
                    capture = %capture_path.display(),
                    ffmpeg = %ffmpeg_path.display(),
                    status = ?output.status.code(),
                    stderr = %stderr.trim(),
                    "Local FFmpeg software decode of captured AMF bitstream failed"
                );
            }
            Err(error) => {
                warn!(
                    capture = %capture_path.display(),
                    ffmpeg = %ffmpeg_path.display(),
                    error = %error,
                    "Failed to launch ffmpeg.exe for AMF software decode validation"
                );
            }
        }
    }
}

fn encoder_extradata(encoder: &ffmpeg_next::codec::encoder::video::Encoder) -> Option<Vec<u8>> {
    unsafe {
        let context = encoder.as_ptr();
        let extradata = (*context).extradata;
        let extradata_size = (*context).extradata_size;
        if extradata.is_null() || extradata_size <= 0 {
            None
        } else {
            Some(slice::from_raw_parts(extradata, extradata_size as usize).to_vec())
        }
    }
}

fn configure_encoder_flags(
    encoder: &mut ffmpeg_next::codec::encoder::video::Video,
    encoder_name: &str,
) {
    if !is_amf_encoder(encoder_name) {
        return;
    }

    let mut flags = codec_flags(encoder);
    flags.remove(ffmpeg_next::codec::Flags::GLOBAL_HEADER);
    flags.insert(ffmpeg_next::codec::Flags::CLOSED_GOP);
    encoder.set_flags(flags);

    info!(
        encoder = encoder_name,
        global_header = flags.contains(ffmpeg_next::codec::Flags::GLOBAL_HEADER),
        closed_gop = flags.contains(ffmpeg_next::codec::Flags::CLOSED_GOP),
        "Applied AMD-specific encoder flags"
    );
}

fn log_encoder_configuration(
    encoder_name: &str,
    encoder: &ffmpeg_next::codec::encoder::video::Encoder,
) {
    let flags = codec_flags(encoder);
    let extradata = encoder_extradata(encoder);
    let extradata_bytes = extradata.as_ref().map_or(0, Vec::len);
    let extradata_format = extradata
        .as_deref()
        .map(describe_extradata_format)
        .unwrap_or("None");
    let (sps_bytes, pps_bytes) = extradata
        .as_deref()
        .and_then(parameter_sets_from_extradata)
        .map(|(sps, pps)| (sps.len(), pps.len()))
        .unwrap_or((0, 0));
    let extradata_prefix = extradata
        .as_deref()
        .map(|bytes| hex_prefix(bytes, 16))
        .unwrap_or_else(|| "none".to_string());

    info!(
        encoder = encoder_name,
        global_header = flags.contains(ffmpeg_next::codec::Flags::GLOBAL_HEADER),
        closed_gop = flags.contains(ffmpeg_next::codec::Flags::CLOSED_GOP),
        extradata_bytes,
        extradata_format,
        sps_bytes,
        pps_bytes,
        extradata_prefix = %extradata_prefix,
        "Encoder H.264 configuration"
    );
}

fn codec_flags<T: AsRef<ffmpeg_next::codec::Context>>(context: &T) -> ffmpeg_next::codec::Flags {
    unsafe {
        let raw_flags = (*context.as_ref().as_ptr()).flags;
        ffmpeg_next::codec::Flags::from_bits_truncate(raw_flags as u32)
    }
}

fn diagnostic_capture_path() -> PathBuf {
    diagnostic_dir().join("amf-first-120-packets.h264")
}

fn diagnostic_dir() -> PathBuf {
    // Write under %APPDATA% so the capture works even when the app is installed read-only under
    // Program Files (the exe directory is not writable by the non-elevated host there).
    if let Some(dir) = crate::settings::app_data_dir() {
        return dir.join("diagnostics");
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("diagnostics")))
        .unwrap_or_else(|| PathBuf::from("diagnostics"))
}

fn find_ffmpeg_exe() -> Option<PathBuf> {
    // ffmpeg.exe is bundled next to the host exe; reading it is fine even under Program Files.
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("ffmpeg.exe")))
        .filter(|path| path.is_file());
    if bundled.is_some() {
        return bundled;
    }

    std::env::var_os("FFMPEG_DIR")
        .map(PathBuf::from)
        .map(|dir| dir.join("bin").join("ffmpeg.exe"))
        .filter(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    mod card_return;
    mod hardware_sizes;
    use super::*;
    use crate::stats::PIPELINE_STATS;

    /// A running pipeline's, for a test that reads nothing it shares.
    fn a_publisher() -> Publisher<'static> {
        Publisher::live(Box::leak(Box::new(SharedControl::new(0, 8_000_000))))
    }

    #[test]
    fn a_delayed_packet_keeps_the_capture_time_of_its_own_frame() {
        let start = Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let mut in_flight = InFlightFrames::default();
        // NVENC holds the startup keyframe until the next frame arrives,
        // which can be many seconds later when a viewer connects.
        in_flight.submitted(0, at(0), 1);
        in_flight.submitted(16_666, at(9_000), 2);
        assert_eq!(in_flight.take(Some(0)), Some((at(0), 1)));
        in_flight.submitted(33_333, at(9_016), 3);
        in_flight.submitted(50_000, at(9_033), 4);
        // A frame the encoder dropped is skipped, not reused.
        assert_eq!(in_flight.take(Some(33_333)), Some((at(9_016), 3)));
        assert_eq!(in_flight.take(Some(50_000)), Some((at(9_033), 4)));
        assert_eq!(in_flight.take(Some(66_666)), None);
        assert_eq!(in_flight.take(None), None);
    }

    #[test]
    fn a_reopened_encoder_labels_packets_with_their_own_capture_time() {
        ffmpeg_next::init().unwrap();
        let start = Instant::now();
        // A fixed cadence, like the synthetic source, so both sessions use
        // the same PTS values.
        let at = |n: u64| start + std::time::Duration::from_micros(n * 1_000_000 / 60);
        let open = || {
            EncoderState::new(
                a_publisher(),
                "libx264",
                640,
                360,
                8_000_000,
                60,
                &mut EncoderInput::Yuv420,
                Opening::First,
                &mut || {},
            )
            .unwrap()
        };
        // Sends frames through the encode loop's calls. With `hold_last`,
        // the last frame's packet is never collected, as when NVENC still
        // holds a viewer's last frame at a reopen.
        let run = |state: &mut EncoderState, frames: std::ops::Range<u64>, hold_last: bool| {
            let mut labels = Vec::new();
            for n in frames.clone() {
                let pts = state.next_pts(at(n), n);
                state.frame.set_pts(Some(pts));
                state.send_frame(pts, at(n), n).unwrap();
                if hold_last && n + 1 == frames.end {
                    break;
                }
                while state.encoder.receive_packet(&mut state.packet).is_ok() {
                    labels.push(state.packet_origin((at(n), n)));
                }
            }
            labels
        };
        // A viewer watches and leaves with frame 5 inside the encoder, the
        // host idles for 8 s, and a new viewer's arrival reopens the encoder.
        let mut first = open();
        let labels = run(&mut first, 0..6, true);
        assert_eq!(labels, (0..5).map(|n| (at(n), n)).collect::<Vec<_>>());
        drop(first);
        let mut second = open();
        let labels = run(&mut second, 480..490, false);
        assert_eq!(labels, (480..490).map(|n| (at(n), n)).collect::<Vec<_>>());
    }

    fn libx264_at(width: u32, height: u32) -> EncoderState {
        EncoderState::new(
            a_publisher(),
            "libx264",
            width,
            height,
            8_000_000,
            60,
            &mut EncoderInput::Yuv420,
            Opening::First,
            &mut || {},
        )
        .unwrap_or_else(|error| panic!("{width}x{height}: {error}"))
    }

    /// swscale gets threads only where it converts every frame: with
    /// Accelerate converting on macOS it is a fallback and runs on one.
    #[test]
    fn swscale_gets_threads_only_where_it_converts_every_frame() {
        let state = libx264_at(96, 64);
        let scaler = state.scaler.as_ref().expect("x264 takes YUV420P");
        #[cfg(target_os = "macos")]
        assert_eq!(
            (state.native_converter.is_some(), scaler.threads()),
            (true, 1)
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(scaler.threads(), input::scaler_threads());
    }

    /// A synthetic capture, in a buffer as capture hands it over.
    fn synthetic_capture(width: u32, height: u32, frame_number: u64) -> Vec<u8> {
        let frame_bytes = width as usize * 4 * height as usize;
        let mut rows = crate::capture::frame_buffer(frame_bytes);
        crate::capture::synthetic::render_synthetic_frame(
            &mut rows[..frame_bytes],
            width,
            height,
            frame_number,
        );
        rows
    }

    /// A screen with an odd height (1680x945, from a report) or width
    /// streams: libx264 refused to open at those sizes, and the pipeline
    /// gave up after six restarts. The encoder opens at the even size below,
    /// takes the capture's frames, and they decode at that size with the
    /// picture intact.
    #[test]
    fn odd_screen_sizes_encode_at_the_even_size_below() {
        ffmpeg_next::init().unwrap();
        for ((width, height), encoded) in [
            ((1680, 945), (1680, 944)),
            ((1365, 768), (1364, 768)),
            ((641, 361), (640, 360)),
            ((1366, 768), (1366, 768)),
        ] {
            let mut state = libx264_at(width, height);
            assert_eq!((state.frame.width(), state.frame.height()), encoded);
            // The same capture size never reopens the session; another does.
            assert!(state.accepts_frame(width, height));
            assert!(!state.accepts_frame(width + 2, height));
            assert!(!state.accepts_frame(width, height + 2));
            let codec = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap();
            let mut decoder = ffmpeg_next::codec::Context::new_with_codec(codec)
                .decoder()
                .video()
                .unwrap();
            let mut decoded = ffmpeg_next::frame::Video::empty();
            let mut counters = Vec::new();
            let start = Instant::now();
            for n in 1..=10u64 {
                let rows = synthetic_capture(width, height, n);
                state.convert(&rows, width as usize * 4).unwrap();
                let captured = start + Duration::from_micros(n * 16_667);
                let pts = state.next_pts(captured, n);
                state.frame.set_pts(Some(pts));
                state.send_frame(pts, captured, n).unwrap();
                while state.encoder.receive_packet(&mut state.packet).is_ok() {
                    if state.h264.needs_parameter_sets() {
                        state
                            .h264
                            .refresh_parameter_sets_from_extradata(encoder_extradata(
                                &state.encoder,
                            ));
                    }
                    // What the transport sends: Annex B with parameter sets.
                    let (annex_b, _) = normalize_h264_payload_with_info(
                        state.packet.data().unwrap_or_default(),
                        state.packet.is_key(),
                        &mut state.h264,
                        &state.opened_encoder,
                    );
                    decoder
                        .send_packet(&ffmpeg_next::Packet::copy(&annex_b))
                        .unwrap();
                    while decoder.receive_frame(&mut decoded).is_ok() {
                        assert_eq!((decoded.width(), decoded.height()), encoded);
                        counters.push(crate::capture::synthetic::decode_frame_counter_from_luma(
                            decoded.data(0),
                            decoded.stride(0),
                            encoded.0,
                        ));
                    }
                }
            }
            assert_eq!(
                counters,
                (1..=counters.len() as u64).collect::<Vec<_>>(),
                "{width}x{height}"
            );
            assert!(counters.len() >= 5, "{width}x{height}: {counters:?}");
        }
    }

    /// The rows of each of `frame`'s planes that hold the picture.
    fn picture(frame: &ffmpeg_next::frame::Video) -> Vec<Vec<u8>> {
        use ffmpeg_next::format::Pixel;
        let mut rows = Vec::new();
        for plane in 0..frame.planes() {
            let bytes = match (frame.format(), plane) {
                (Pixel::BGRA | Pixel::BGRZ, _) => frame.width() as usize * 4,
                (Pixel::NV12, 1) => frame.plane_width(1) as usize * 2,
                _ => frame.plane_width(plane) as usize,
            };
            for y in 0..frame.plane_height(plane) as usize {
                rows.push(frame.data(plane)[y * frame.stride(plane)..][..bytes].to_vec());
            }
        }
        rows
    }

    /// A capture with an odd last column or row encodes exactly what the
    /// rest of it, alone, does: the crop leaves that column and row out and
    /// resamples nothing, on every input path (swscale to YUV420P and NV12,
    /// Accelerate on macOS, the BGRA copy NVENC reads), with or without
    /// padding after the capture's last row.
    #[test]
    fn cropping_changes_no_pixel_of_the_picture() {
        use ffmpeg_next::format::Pixel;
        ffmpeg_next::init().unwrap();
        for (width, height) in [(1365u32, 945u32), (1365, 944), (1366, 945)] {
            let (even_width, even_height) = encoded_size(width, height);
            let capture = synthetic_capture(width, height, 77);
            let row_bytes = width as usize * 4;
            let unpadded = &capture[..row_bytes * height as usize];
            // The capture's top-left even_width x even_height, alone.
            let even_bytes = even_width as usize * 4;
            let mut alone = crate::capture::frame_buffer(even_bytes * even_height as usize);
            for y in 0..even_height as usize {
                alone[y * even_bytes..][..even_bytes]
                    .copy_from_slice(&capture[y * row_bytes..][..even_bytes]);
            }
            let mut paths = vec!["YUV420P", "NV12", "BGRA"];
            if cfg!(target_os = "macos") {
                paths.push("Accelerate");
            }
            for path in paths {
                let label = format!("{width}x{height} {path}");
                let mut state = libx264_at(width, height);
                // The frame and conversion an encoder that takes `path` has.
                #[cfg(target_os = "macos")]
                if path != "Accelerate" {
                    state.native_converter = None;
                }
                let format = match path {
                    "NV12" => Pixel::NV12,
                    "BGRA" => Pixel::BGRA,
                    _ => Pixel::YUV420P,
                };
                state.frame = ffmpeg_next::frame::Video::new(format, even_width, even_height);
                state.scaler = input::conversion_context(
                    format,
                    even_width,
                    even_height,
                    input::scaler_threads(),
                )
                .unwrap();
                assert_eq!(state.scaler.is_some(), format != Pixel::BGRA);
                state.convert(&alone, even_bytes).unwrap();
                let expected = picture(&state.frame);
                for rows in [&capture[..], unpadded] {
                    state.frame = ffmpeg_next::frame::Video::new(format, even_width, even_height);
                    state.convert(rows, row_bytes).unwrap();
                    assert_eq!(picture(&state.frame), expected, "{label}");
                }
                // Accelerate converted each, with no fallback to swscale.
                #[cfg(target_os = "macos")]
                assert_eq!(state.native_converter.is_some(), path == "Accelerate");
                if format == Pixel::BGRA {
                    let rows = capture.chunks(row_bytes).take(even_height as usize);
                    for (y, row) in rows.enumerate() {
                        assert_eq!(expected[y], row[..even_bytes], "{label} row {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn nvenc_and_qsv_make_a_requested_keyframe_an_idr() {
        for (name, option) in [
            ("h264_nvenc", "forced-idr"),
            ("hevc_nvenc", "forced-idr"),
            ("h264_qsv", "forced_idr"),
            ("hevc_qsv", "forced_idr"),
        ] {
            assert_eq!(encoder_options(name).get(option), Some("1"), "{name}");
        }
        for name in ["h264_nvenc", "hevc_nvenc"] {
            assert_eq!(encoder_options(name).get("delay"), Some("0"), "{name}");
        }
    }

    /// Encodes frame `n` as the encode loop does, and returns each packet
    /// that came out: whether the transport takes it as a keyframe, and the
    /// capture time and number of its frame.
    fn encode(
        state: &mut EncoderState,
        n: u64,
        captured: Instant,
        force_idr: bool,
    ) -> Vec<(bool, Instant, u64)> {
        let pts = state.next_pts(captured, n);
        state.frame.set_pts(Some(pts));
        prepare_frame_for_encode(
            &mut state.frame,
            n,
            &state.opened_encoder,
            &mut 0,
            force_idr,
        );
        state.send_frame(pts, captured, n).unwrap();
        let mut packets = Vec::new();
        while state.encoder.receive_packet(&mut state.packet).is_ok() {
            if state.h264.needs_parameter_sets() {
                state
                    .h264
                    .refresh_parameter_sets_from_extradata(encoder_extradata(&state.encoder));
            }
            let packet_is_key = state.packet.is_key();
            let (_, info) = normalize_h264_payload_with_info(
                state.packet.data().unwrap_or_default(),
                packet_is_key,
                &mut state.h264,
                &state.opened_encoder,
            );
            let is_keyframe = info.is_keyframe(packet_is_key, &state.opened_encoder);
            let (origin, sequence) = state.packet_origin((captured, n));
            packets.push((is_keyframe, origin, sequence));
        }
        packets
    }

    /// The value of an integer option on the opened encoder.
    fn encoder_option(state: &EncoderState, option: &str) -> u64 {
        let option = std::ffi::CString::new(option).unwrap();
        let mut value = 0;
        let result = unsafe {
            ffmpeg_next::ffi::av_opt_get_int(
                state.encoder.as_ptr().cast_mut().cast(),
                option.as_ptr(),
                ffmpeg_next::ffi::AV_OPT_SEARCH_CHILDREN,
                &mut value,
            )
        };
        assert_eq!(result, 0, "no option {option:?}");
        value.try_into().unwrap()
    }

    /// A viewer back within the second screen's grace period finds the
    /// encoder in the middle of a GOP, and a static second screen resends
    /// its picture every 750 ms. NVENC answered the session's keyframe
    /// request with an I-frame the transport cannot start a session from,
    /// so the first picture waited for the GOP's next IDR, 30 frames on:
    /// 22 s, and the iPad gave up after 10. Runs each encoder that opens
    /// here: NVENC on an NVIDIA PC, libx264 everywhere.
    #[test]
    fn a_viewer_back_mid_gop_starts_from_the_keyframe_it_asked_for() {
        use crate::transport::{first_frame_gate, FirstFrame};
        use std::time::Duration;
        ffmpeg_next::init().unwrap();
        let start = Instant::now();
        let mut tested = Vec::new();
        for name in ["h264_nvenc", "h264_qsv", "libx264"] {
            let Ok(mut state) = EncoderState::new(
                a_publisher(),
                name,
                1280,
                720,
                8_000_000,
                60,
                &mut EncoderInput::Yuv420,
                Opening::First,
                &mut || {},
            ) else {
                continue;
            };
            tested.push(name);
            // The last viewer watched 40 frames at 60 fps and left.
            for n in 0..40 {
                encode(
                    &mut state,
                    n,
                    start + Duration::from_micros(n * 16_667),
                    n == 0,
                );
            }
            // It comes back 5 s later; its session asks for a keyframe.
            let back = start + Duration::from_secs(5);
            let mut force_idr = true;
            let mut first = None;
            'frames: for n in 40..60 {
                let captured = back + Duration::from_millis(10 + (n - 40) * 750);
                for (is_keyframe, origin, sequence) in
                    encode(&mut state, n, captured, std::mem::take(&mut force_idr))
                {
                    match first_frame_gate(is_keyframe, origin, Some(back)) {
                        FirstFrame::Send => {
                            first = Some((n, sequence));
                            break 'frames;
                        }
                        FirstFrame::Skip => {}
                        FirstFrame::SkipAndRequestKeyframe => force_idr = true,
                    }
                }
            }
            // The requested frame itself opens the session, as soon as the
            // encoder's configured delay lets it out: at once on NVENC with
            // delay=0 and libx264 with zerolatency, and once QSV has its
            // async_depth frames queued (set to 1).
            let (submitted, sequence) =
                first.unwrap_or_else(|| panic!("{name}: no frame could open the session"));
            assert_eq!(sequence, 40, "{name}: the session opened on a later frame");
            let held = match name {
                "h264_nvenc" => encoder_option(&state, "delay"),
                "h264_qsv" => encoder_option(&state, "async_depth") - 1,
                _ => 0,
            };
            assert!(
                submitted - 40 <= held,
                "{name}: frame 40 came out after frame {submitted}, more than {held} frames late"
            );
        }
        eprintln!("encoders tested: {tested:?}");
        assert!(tested.contains(&"libx264"));
    }

    #[test]
    fn startup_tries_other_hardware_before_software() {
        let mut attempts = Vec::new();
        let (selected, ()) =
            open_remaining_encoders(("h264_nvenc", "test"), None, no_list, |name| {
                attempts.push(name.to_string());
                match name {
                    "h264_qsv" => Ok(()),
                    _ => Err("device unavailable".into()),
                }
            })
            .unwrap();
        assert_eq!(attempts, ["h264_amf", "h264_qsv"]);
        assert_eq!(selected, "h264_qsv");
    }

    #[test]
    fn failed_quick_sync_can_use_the_same_cards_vaapi_device_before_software() {
        let mut attempts = Vec::new();
        let (selected, ()) = open_remaining_encoders(
            ("h264_qsv", "unavailable"),
            Some(GpuVendor::Intel),
            || Some(vec![GpuVendor::Intel]),
            |name| {
                attempts.push(name.to_string());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(attempts, ["h264_vaapi"]);
        assert_eq!(selected, "h264_vaapi");
    }

    /// No adapter list: off Windows, or DXGI could not list every card.
    fn no_list() -> Option<Vec<GpuVendor>> {
        None
    }

    /// The encoders the fallback tries after `failed`, given the vendors
    /// DXGI lists, and the one chosen: `opens` and libx264 open, nothing
    /// else does.
    fn fallback(
        failed: &str,
        vendors: Option<Vec<GpuVendor>>,
        opens: &str,
    ) -> (Vec<String>, &'static str) {
        let mut attempts = Vec::new();
        let (selected, ()) = open_remaining_encoders(
            (failed, "test"),
            None,
            || vendors,
            |name| {
                attempts.push(name.to_string());
                if name == opens || name == "libx264" {
                    Ok(())
                } else {
                    Err("device unavailable".into())
                }
            },
        )
        .unwrap();
        (attempts, selected)
    }

    #[test]
    fn the_fallback_tries_the_listed_cards_encoders_first() {
        use GpuVendor::{Amd, Intel, Nvidia};
        // An NVIDIA desktop whose NVENC failed: the other encoders are still
        // tried, as before, but its own card has none.
        assert_eq!(
            fallback("h264_nvenc", Some(vec![Nvidia]), "none").0,
            ["h264_amf", "h264_qsv", "libx264"]
        );
        // RTX + Radeon iGPU: AMF, then Quick Sync.
        assert_eq!(
            fallback("h264_nvenc", Some(vec![Nvidia, Amd]), "h264_amf"),
            (vec!["h264_amf".to_string()], "h264_amf")
        );
        // An Intel PC whose Quick Sync failed once, then an AMD eGPU: AMF
        // moves ahead of NVENC, because the adapters are read when the
        // fallback runs, not at launch.
        assert_eq!(
            fallback("h264_qsv", Some(vec![Intel]), "none").0,
            ["h264_nvenc", "h264_amf", "libx264"]
        );
        assert_eq!(
            fallback("h264_qsv", Some(vec![Intel, Amd]), "h264_amf"),
            (vec!["h264_amf".to_string()], "h264_amf")
        );
        // VideoToolbox never asks, and falls back to software only off macOS.
        let mut attempts = Vec::new();
        let result = open_remaining_encoders(
            ("h264_videotoolbox", "test"),
            None,
            || panic!("asked"),
            |name| {
                attempts.push(name.to_string());
                Ok(())
            },
        );
        if cfg!(target_os = "macos") {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("no software encoder fallback"), "{error}");
            assert!(attempts.is_empty());
        } else {
            assert_eq!(result.unwrap().0, "libx264");
            assert_eq!(attempts, ["libx264"]);
        }
    }

    #[test]
    fn an_nvidia_card_windows_does_not_list_still_takes_over() {
        // An Intel display adapter and an NVIDIA card in TCC mode, which DXGI
        // does not list: Quick Sync fails, NVENC works.
        assert_eq!(
            fallback("h264_qsv", Some(vec![GpuVendor::Intel]), "h264_nvenc"),
            (vec!["h264_nvenc".to_string()], "h264_nvenc")
        );
        // The same with an AMD display adapter.
        assert_eq!(
            fallback("h264_amf", Some(vec![GpuVendor::Amd]), "h264_nvenc"),
            (vec!["h264_nvenc".to_string()], "h264_nvenc")
        );
    }

    #[test]
    fn an_incomplete_adapter_list_keeps_the_usual_order() {
        // DXGI described the NVIDIA card, then failed on the Intel one (see
        // `gpu::tests`): no list, so Quick Sync is tried, after AMF, as
        // before.
        assert_eq!(
            fallback("h264_nvenc", None, "h264_qsv"),
            (
                vec!["h264_amf".to_string(), "h264_qsv".to_string()],
                "h264_qsv"
            )
        );
        assert_eq!(
            fallback("h264_qsv", None, "none").0,
            ["h264_nvenc", "h264_amf", "libx264"]
        );
    }

    #[test]
    fn an_unknown_vendor_moves_no_encoder() {
        use GpuVendor::{Intel, Unknown};
        // A card DXGI lists under a vendor ID with no encoder here (Windows'
        // basic display adapter before a driver is installed, a remote or
        // virtual display card): every hardware encoder is still tried, in
        // the usual order.
        assert_eq!(
            fallback("h264_nvenc", Some(vec![Unknown]), "h264_qsv"),
            (
                vec!["h264_amf".to_string(), "h264_qsv".to_string()],
                "h264_qsv"
            )
        );
        // Beside it, a listed vendor's encoder still comes first.
        assert_eq!(
            fallback("h264_nvenc", Some(vec![Unknown, Intel]), "none").0,
            ["h264_qsv", "h264_amf", "libx264"]
        );
    }

    #[test]
    fn a_hybrid_pc_tries_both_listed_cards_before_the_others() {
        use GpuVendor::{Amd, Intel, Nvidia};
        // An Intel + NVIDIA laptop whose NVENC failed: Quick Sync, then AMF.
        assert_eq!(
            fallback("h264_nvenc", Some(vec![Intel, Nvidia]), "none").0,
            ["h264_qsv", "h264_amf", "libx264"]
        );
        // A Radeon + Intel laptop whose AMF failed: Quick Sync before NVENC,
        // which is not probed when Quick Sync works.
        assert_eq!(
            fallback("h264_amf", Some(vec![Amd, Intel]), "h264_qsv"),
            (vec!["h264_qsv".to_string()], "h264_qsv")
        );
        assert_eq!(
            fallback("h264_amf", Some(vec![Amd, Intel]), "none").0,
            ["h264_qsv", "h264_nvenc", "libx264"]
        );
    }

    /// What `run` logs on this thread, as the log file has it.
    fn logged<R>(run: impl FnOnce() -> R) -> (R, Vec<String>) {
        use std::sync::Arc;
        struct Sink(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
        let writer = Arc::clone(&out);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Sink(Arc::clone(&writer)))
            .finish();
        crate::logging::prepare_log_capture();
        let result = tracing::subscriber::with_default(subscriber, run);
        let lines = String::from_utf8(out.lock().clone()).unwrap();
        (result, lines.lines().map(str::to_string).collect())
    }

    /// An open that returned, as every open but a wait-limited one in the
    /// lane does.
    fn now(opened: Opened) -> OpenResult {
        match opened {
            Opened::Now(result) => result,
            Opened::Behind(_) => panic!("the open went on in the background"),
        }
    }

    /// A real FFmpeg open that fails with an FFmpeg error line: libx264,
    /// which opens on the calling thread, with no picture size.
    fn failing_open(opening: Opening) -> Vec<String> {
        ffmpeg_next::init().unwrap();
        crate::diagnostics::install_ffmpeg_logging();
        let codec = ffmpeg_next::encoder::find_by_name("libx264").expect("libx264");
        let video = move || {
            let mut video = ffmpeg_next::codec::Context::new_with_codec(codec)
                .encoder()
                .video()?;
            video.set_format(ffmpeg_next::format::Pixel::YUV420P);
            video.set_time_base(ffmpeg_next::Rational(1, 60));
            Ok(video)
        };
        let (opened, lines) = logged(|| {
            now(open_encoder_on(
                crate::stall::lanes(),
                video,
                "libx264",
                opening,
                &mut || {},
            ))
        });
        assert!(matches!(opened, Ok(Err(_))), "the open must fail");
        lines
            .into_iter()
            .filter(|line| line.contains("ffmpeg"))
            .collect()
    }

    #[test]
    fn ffmpeg_errors_are_warnings_only_while_an_encoder_is_one_of_several() {
        let probed = failing_open(Opening::Probe(Instant::now() + FIRST_PICTURE_WAIT));
        assert!(!probed.is_empty());
        assert!(
            probed
                .iter()
                .all(|line| line.contains(" WARN ") && line.contains("ffmpeg_level=16")),
            "{probed:?}"
        );
        // After the probe, and for an open with nothing after it, FFmpeg's
        // errors are errors again.
        for opening in [Opening::First, Opening::Reopen] {
            let lines = failing_open(opening);
            assert!(
                lines.iter().any(|line| line.contains(" ERROR ")),
                "{opening:?}: {lines:?}"
            );
            assert_eq!(
                lines.iter().filter(|line| line.contains(" WARN ")).count(),
                0,
                "{opening:?}: {lines:?}"
            );
        }
        // The pipeline's first open probes, except the last resort.
        let by = Instant::now() + FIRST_PICTURE_WAIT;
        assert_eq!(first_open("h264_nvenc", by), Opening::Probe(by));
        assert_eq!(first_open("hevc_amf", by), Opening::Probe(by));
        assert_eq!(first_open("libx265", by), Opening::Probe(by));
        assert_eq!(first_open("h264_videotoolbox", by), Opening::Probe(by));
        assert_eq!(first_open("libx264", by), Opening::First);
        // A probe has the first open's limits.
        assert_eq!(
            open_limits("h264_qsv", Opening::Probe(Instant::now())),
            open_limits("h264_qsv", Opening::First)
        );
    }

    #[test]
    fn a_probe_on_the_encoder_lane_thread_lowers_that_threads_errors() {
        use crate::stall::{no_hooks, run_in, Call, Lanes, Wait};
        use std::time::Duration;
        crate::diagnostics::install_ffmpeg_logging();
        let lanes: &'static Lanes = Box::leak(Box::new(Lanes::new()));
        let log_error = || {
            let message = std::ffi::CString::new("probe check %d\n").unwrap();
            unsafe {
                ffmpeg_next::ffi::av_log(
                    std::ptr::null_mut(),
                    ffmpeg_next::ffi::AV_LOG_ERROR,
                    message.as_ptr(),
                    7i32,
                );
            }
        };
        // The call's thread logs to the caller's log here, as it does to the
        // app's one log file in the app.
        let lines = |probe: bool| {
            let (result, lines) = logged(|| {
                let dispatch = tracing::dispatcher::get_default(Clone::clone);
                run_in(
                    lanes,
                    Call::EncoderOpen,
                    Wait {
                        limits: Call::EncoderOpen.limits(),
                        slice: Duration::from_millis(1),
                        now: Instant::now,
                    },
                    move || {
                        tracing::dispatcher::with_default(&dispatch, || {
                            if probe {
                                crate::diagnostics::while_probing(log_error)
                            } else {
                                log_error()
                            }
                        })
                    },
                    || {},
                    no_hooks(),
                )
            });
            assert!(result.is_ok());
            lines
                .into_iter()
                .filter(|line| line.contains("probe check 7"))
                .collect::<Vec<_>>()
        };
        let probed = lines(true);
        assert_eq!(probed.len(), 1);
        assert!(probed[0].contains(" WARN "), "{probed:?}");
        let plain = lines(false);
        assert_eq!(plain.len(), 1);
        assert!(plain[0].contains(" ERROR "), "{plain:?}");
        // The caller's thread was never marked.
        let (_, own) = logged(log_error);
        assert!(own.iter().any(|line| line.contains(" ERROR ")), "{own:?}");
    }

    #[test]
    fn one_error_names_every_encoder_when_none_opens() {
        let ((result, attempts), lines) = logged(|| {
            let mut attempts = Vec::new();
            let result = open_remaining_encoders::<()>(
                ("h264_nvenc", "h264_nvenc open failed: FFmpeg code=-38"),
                None,
                || Some(vec![GpuVendor::Nvidia, GpuVendor::Intel]),
                |name| {
                    attempts.push(name.to_string());
                    Err(format!("{name} open failed: device unavailable").into())
                },
            );
            (result, attempts)
        });
        assert!(result.is_err());
        assert_eq!(attempts, ["h264_qsv", "h264_amf", "libx264"]);
        let errors: Vec<_> = lines
            .iter()
            .filter(|line| line.contains(" ERROR "))
            .collect();
        assert_eq!(errors.len(), 1, "{lines:?}");
        for reason in [
            "h264_nvenc open failed: FFmpeg code=-38",
            "h264_qsv open failed: device unavailable",
            "h264_amf open failed: device unavailable",
            "libx264 open failed: device unavailable",
        ] {
            assert!(errors[0].contains(reason), "{reason}: {}", errors[0]);
        }
        // An encoder that opens logs no error.
        let (_, lines) = logged(|| {
            open_remaining_encoders(("h264_nvenc", "failed"), None, no_list, |name| match name {
                "libx264" => Ok(()),
                _ => Err("device unavailable".into()),
            })
            .unwrap()
        });
        assert!(
            !lines.iter().any(|line| line.contains(" ERROR ")),
            "{lines:?}"
        );
    }

    #[test]
    fn packed_windows_driver_versions_give_the_nvidia_release_number() {
        let version = |a: u64, b: u64, c: u64, d: u64| a << 48 | b << 32 | c << 16 | d;
        // Field drivers: GTX 1650 on 517.18, RTX 4060 laptop on 566.07.
        let old = version(31, 0, 15, 1718);
        let laptop = version(32, 0, 15, 6607);
        let first_new_enough = version(32, 0, 15, 7000);
        let current = version(32, 0, 16, 2101);
        assert_eq!(nvidia_release(old), 51_718);
        assert_eq!(nvidia_release(laptop), 56_607);
        assert_eq!(nvidia_release(first_new_enough), NVENC_MIN_RELEASE);
        assert_eq!(nvidia_release(current), 62_101);
        assert_eq!(nvidia_release(version(21, 21, 13, 7654)), 37_654);
        assert_eq!(
            NVENC_MIN_RELEASE,
            NVENC_MIN_DRIVER.parse::<u32>().unwrap() * 100
        );
    }

    fn nvidia_adapter(device_id: u32) -> NvidiaAdapter {
        NvidiaAdapter {
            device_id,
            driver_version: None,
        }
    }

    #[test]
    fn pci_device_ids_distinguish_pre_maxwell_cards_from_newer_cards() {
        use NvidiaDriverUpdate::{Supported, Unsupported};

        for id in [
            0x0649, // GeForce 9600M GT
            0x06c0, // GeForce GTX 480
            0x1180, // GeForce GTX 680
            0x128b, // GeForce GT 710
            0x130b, // GK110 Q12U-1
        ] {
            assert_eq!(nvidia_card(&[nvidia_adapter(id)]), Unsupported, "{id:#06x}");
        }
        for id in [
            0x1340, // GeForce 830M
            0x1341, // GeForce 840M
            0x1380, // GeForce GTX 750 Ti
            0x1b80, // GeForce GTX 1080
        ] {
            assert_eq!(nvidia_card(&[nvidia_adapter(id)]), Supported, "{id:#06x}");
        }
    }

    #[test]
    fn a_maxwell_card_keeps_the_update_option_on_a_pc_with_a_kepler_card() {
        assert_eq!(
            nvidia_card(&[nvidia_adapter(0x1180), nvidia_adapter(0x1380)]),
            NvidiaDriverUpdate::Supported
        );
    }

    #[test]
    fn the_card_is_unknown_when_no_nvidia_adapter_was_read() {
        assert_eq!(nvidia_card(&[]), NvidiaDriverUpdate::Unknown);
    }

    #[test]
    fn the_card_and_ffmpeg_error_determine_the_nvidia_notice() {
        use NvidiaDriverUpdate::{Supported, Unknown, Unsupported};
        // ffmpeg-next converts the loader's raw -1 to EPERM.
        assert_eq!(
            ffmpeg_next::Error::from(-1),
            ffmpeg_next::Error::Other { errno: libc::EPERM }
        );
        for errno in [libc::ENOSYS, libc::EPERM] {
            assert_eq!(nvidia_notice(Unsupported, errno, None), Some(Unsupported));
        }
        for card in [Supported, Unknown] {
            let old_driver = Some(56_607);
            assert_eq!(nvidia_notice(card, libc::ENOSYS, old_driver), Some(card));
            assert_eq!(nvidia_notice(card, libc::EPERM, old_driver), None);
            assert_eq!(nvidia_notice(card, libc::ENOSYS, Some(57_000)), None);
            assert_eq!(nvidia_notice(card, libc::ENOSYS, None), None);
        }
        for card in [Unsupported, Supported, Unknown] {
            assert_eq!(nvidia_notice(card, libc::EINVAL, Some(56_607)), None);
        }
    }

    #[test]
    fn only_nvenc_driver_errors_read_nvidia_adapters() {
        use ffmpeg_next::Error;
        let publisher = a_publisher();
        note_nvidia_driver(
            publisher,
            "h264_amf",
            Error::Other {
                errno: libc::ENOSYS,
            },
            || panic!("read adapters for AMF"),
        );
        note_nvidia_driver(publisher, "h264_nvenc", Error::External, || {
            panic!("read adapters for an unrelated NVENC error")
        });

        note_nvidia_driver(
            publisher,
            "h264_nvenc",
            Error::Other {
                errno: libc::ENOSYS,
            },
            || {
                vec![
                    NvidiaAdapter {
                        device_id: 0x1180,
                        driver_version: Some(14 << 16 | 7000),
                    },
                    NvidiaAdapter {
                        device_id: 0x1380,
                        driver_version: Some(15 << 16 | 7000),
                    },
                ]
            },
        );
        assert_eq!(publisher.stats.lock().nvidia_driver_update(), None);
    }

    #[test]
    fn a_fresh_read_with_a_supported_card_clears_the_old_card_notice() {
        let publisher = a_publisher();
        let error = ffmpeg_next::Error::Other {
            errno: libc::ENOSYS,
        };
        note_nvidia_driver(publisher, "h264_nvenc", error, || {
            vec![nvidia_adapter(0x1180)]
        });
        assert_eq!(
            publisher.stats.lock().nvidia_driver_update(),
            Some(NvidiaDriverUpdate::Unsupported)
        );

        note_nvidia_driver(publisher, "h264_nvenc", error, || {
            vec![NvidiaAdapter {
                device_id: 0x1380,
                driver_version: Some(15 << 16 | 7000),
            }]
        });
        assert_eq!(publisher.stats.lock().nvidia_driver_update(), None);
    }

    #[test]
    fn a_failed_adapter_description_leaves_the_nvidia_inventory_unknown() {
        let adapters = nvidia_adapters_listed(
            |index| Ok((index < 2).then_some(index)),
            |&index| match index {
                0 => Ok((GpuVendor::Nvidia, 0x1180, false)),
                _ => Err(()),
            },
            |_| Some(15 << 16 | 1718),
        );
        assert_eq!(nvidia_card(&adapters), NvidiaDriverUpdate::Unknown);
        assert!(adapters.is_empty());
    }

    #[test]
    fn an_enumeration_error_leaves_the_nvidia_inventory_unknown() {
        let adapters = nvidia_adapters_listed(
            |index| match index {
                0 => Ok(Some(index)),
                _ => Err(()),
            },
            |_| Ok((GpuVendor::Nvidia, 0x1380, false)),
            |_| Some(15 << 16 | 6607),
        );
        assert_eq!(nvidia_card(&adapters), NvidiaDriverUpdate::Unknown);
        assert!(adapters.is_empty());
    }

    #[test]
    fn a_software_adapter_is_ignored_in_the_nvidia_inventory() {
        let adapters = nvidia_adapters_listed(
            |index| Ok::<_, ()>((index < 2).then_some(index)),
            |&index| match index {
                0 => Ok((GpuVendor::Nvidia, 0x1180, false)),
                _ => Ok((GpuVendor::Nvidia, 0x1380, true)),
            },
            |&index| {
                assert_eq!(index, 0, "queried the software adapter's driver");
                Some(15 << 16 | 1718)
            },
        );
        assert_eq!(nvidia_card(&adapters), NvidiaDriverUpdate::Unsupported);
    }

    #[test]
    fn the_nvenc_open_error_records_the_notice_before_the_yuv_retry_can_stall() {
        use ffmpeg_next::format::Pixel;
        let publisher = a_publisher();
        let mut input = EncoderInput::Automatic;
        let result = open_at_input(
            &mut input,
            "h264_nvenc",
            &[Pixel::BGRA, Pixel::YUV420P],
            |pixel_format| {
                if pixel_format == Pixel::YUV420P {
                    assert_eq!(
                        publisher.stats.lock().nvidia_driver_update(),
                        Some(NvidiaDriverUpdate::Unsupported)
                    );
                    return Err(Box::new(OpenStalled("YUV420 open timed out".into())));
                }
                EncoderState::opened_with(
                    publisher,
                    Ok(Err(ffmpeg_next::Error::from(-1))),
                    &SessionArgs {
                        encoder_name: "h264_nvenc".into(),
                        size: (1280, 720),
                        bitrate_bps: 8_000_000,
                        target_fps: 60,
                        pixel_format,
                        legacy_pts: false,
                    },
                    || vec![nvidia_adapter(0x0649)],
                )
            },
        );
        assert_eq!(input, EncoderInput::Yuv420);
        assert!(is_open_stall(result.err().unwrap().as_ref()));
    }

    #[test]
    fn a_stuck_hardware_open_falls_through_to_software_without_waiting_again() {
        use crate::stall::{run_in, Call, Lanes, Stall, Wait};
        use std::time::Duration;
        let lanes: &'static Lanes = Box::leak(Box::new(Lanes::new()));
        // A clock 100 ms on per read: NVENC's 15 s limit passes in 150 reads.
        let clock = || {
            let start = Instant::now();
            let reads = std::sync::atomic::AtomicU64::new(0);
            move || start + Duration::from_millis(100 * reads.fetch_add(1, Ordering::SeqCst))
        };
        let (release, released) = std::sync::mpsc::channel::<()>();
        let mut stuck = Some(move || {
            let _ = released.recv();
        });
        let mut open = |name: &str| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            if !takes_codec_lock(name) {
                return Ok(());
            }
            let wait = Wait {
                limits: crate::stall::encoder_open_limits(name),
                slice: Duration::from_millis(1),
                now: clock(),
            };
            // Only the first open hangs; any other would return at once.
            let call = stuck.take();
            run_in(
                lanes,
                Call::EncoderOpen,
                wait,
                move || {
                    if let Some(call) = call {
                        call();
                    }
                },
                || {},
                crate::stall::no_hooks(),
            )
            .map_err(|stall: Stall| stall.to_string().into())
        };
        // NVENC hangs and is given up on at its limit.
        let error = open("h264_nvenc").unwrap_err().to_string();
        assert!(
            error.contains("encoder_open did not return within"),
            "{error}"
        );
        // AMF and QSV open under FFmpeg's lock that NVENC still holds: they
        // are refused at once, and x264 opens.
        let started = Instant::now();
        let mut attempts = Vec::new();
        let (selected, ()) =
            open_remaining_encoders(("h264_nvenc", "test"), None, no_list, |name| {
                attempts.push(name.to_string());
                open(name)
            })
            .unwrap();
        assert_eq!(attempts, ["h264_amf", "h264_qsv", "libx264"]);
        assert_eq!(selected, "libx264");
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = release.send(());
    }

    /// Opens `name` as `EncoderState::new` does: in `lanes` under its own
    /// limit if it takes FFmpeg's lock, with a clock 100 ms on per read, so
    /// a limit passes however slowly the machine runs. `call` is the open.
    fn open_in(
        lanes: &'static crate::stall::Lanes,
        name: &str,
        opening: Opening,
        call: impl FnOnce() + Send + 'static,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        use crate::stall::{no_hooks, run_in, Call, Wait};
        if !takes_codec_lock(name) {
            return Ok(name.to_string());
        }
        let start = Instant::now();
        let reads = std::sync::atomic::AtomicU64::new(0);
        let wait = Wait {
            limits: open_limits(name, opening),
            slice: Duration::from_millis(1),
            now: move || start + Duration::from_millis(100 * reads.fetch_add(1, Ordering::SeqCst)),
        };
        match run_in(lanes, Call::EncoderOpen, wait, call, || {}, no_hooks()) {
            Ok(()) => Ok(name.to_string()),
            Err(stall) => Err(Box::new(OpenStalled(format!(
                "{name} open failed: {stall}"
            )))),
        }
    }

    /// An open that blocks until the sender sends or is dropped.
    fn stuck_open() -> (std::sync::mpsc::Sender<()>, impl FnOnce() + Send + 'static) {
        let (release, released) = std::sync::mpsc::channel::<()>();
        (release, move || {
            let _ = released.recv();
        })
    }

    fn lane_clear(lanes: &crate::stall::Lanes) -> bool {
        lanes.abandoned(crate::stall::Call::EncoderOpen) == 0
    }

    fn wait_for_clear_lane(lanes: &crate::stall::Lanes) {
        // Backstop only; the late open returns as soon as it is released.
        let deadline = Instant::now() + Duration::from_secs(60);
        while !lane_clear(lanes) {
            assert!(
                Instant::now() < deadline,
                "the stuck open's lane did not free"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// How a reopen in [`Pipeline::frame`] ends.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Reopen {
        Opens,
        /// Given up on: the open holds the lane until the test clears it.
        Stalls,
        Fails,
    }

    /// The encode loop's choice of encoder for a session that is open, one
    /// frame at a time, making the loop's calls in its order. The test sets
    /// the inputs (HEVC wanted, the client's session and whether it decodes
    /// HEVC, bitrate, frame rate, the lane, the clock) and says how each
    /// reopen ends.
    struct Pipeline {
        recovery: StallRecovery,
        encoder_name: String,
        hevc_open_failed: bool,
        failed_reopen: Option<(String, u32, u32)>,
        negotiated: Option<(bool, Option<u32>)>,
        undecodable_retry: UndecodableRetry,
        /// The client's session; `None` with no client.
        session: Option<u32>,
        client_hevc: bool,
        /// Encoder, bitrate and frame rate of the open session.
        opened: (String, u32, u32),
        pacer: BitratePacer,
        /// Bitrate changes the open libx264 or Quick Sync session took in
        /// place.
        in_place: usize,
        /// A Quick Sync session refused a bitrate change in place.
        qsv_refused: bool,
        /// An NVENC session did: a card that cannot change its bitrate live.
        nvenc_refused: bool,
        /// Whether FFmpeg reconfigures an NVENC session for a change made
        /// in place (see `nvenc_reconfigured`).
        nvenc_reconfigures: bool,
        /// The session was dropped after a refused change; the next frame
        /// opens one, as the encode loop's first open does.
        dropped: bool,
        /// The user's preference.
        hevc_wanted: bool,
        bitrate: u32,
        fps: u32,
        keyframe: bool,
        lane_clear: bool,
        now: Instant,
    }

    impl Pipeline {
        /// `opened` streams at 15 Mbps (where ABR starts) and 60 fps, and
        /// `encoder_name` is the H.264 encoder. HEVC is wanted if `opened`
        /// is HEVC.
        fn new(encoder_name: &str, opened: &str, now: Instant) -> Self {
            Self {
                recovery: StallRecovery::default(),
                encoder_name: encoder_name.to_string(),
                hevc_open_failed: false,
                failed_reopen: None,
                negotiated: None,
                undecodable_retry: UndecodableRetry::default(),
                session: Some(1),
                client_hevc: true,
                opened: (opened.to_string(), 15_000_000, 60),
                pacer: BitratePacer::default(),
                in_place: 0,
                qsv_refused: false,
                // As on a card that cannot change its bitrate live: these
                // tests reopen NVENC sessions with bitrate changes.
                nvenc_refused: true,
                nvenc_reconfigures: true,
                dropped: false,
                hevc_wanted: is_hevc_encoder(opened),
                bitrate: 15_000_000,
                fps: 60,
                keyframe: false,
                lane_clear: true,
                now,
            }
        }

        /// One frame. The encoder it reopened to, if it reopened.
        fn frame(&mut self, reopen: Reopen) -> Option<String> {
            let client_hevc = self.session.is_some() && self.client_hevc;
            let hevc_wanted = self.hevc_wanted && client_hevc;
            if !hevc_wanted {
                self.hevc_open_failed = false;
            }
            let preferred = if hevc_wanted && !self.hevc_open_failed {
                hevc_encoder_for(&self.encoder_name).unwrap().to_string()
            } else {
                self.encoder_name.clone()
            };
            let desired = self
                .recovery
                .encoder_for_frame(&preferred, self.now, self.lane_clear);
            forget_failed_reopen(
                &mut self.failed_reopen,
                &mut self.negotiated,
                (hevc_wanted, self.session),
                &desired,
            );
            let undecodable =
                self.session.is_some() && !client_hevc && is_hevc_encoder(&self.opened.0);
            self.undecodable_retry
                .frame(undecodable, &mut self.failed_reopen, self.now);
            if std::mem::take(&mut self.dropped) {
                self.opened = (desired.clone(), self.bitrate, self.fps);
                self.pacer.opened(self.now);
                self.failed_reopen = None;
                return Some(desired);
            }
            // As `update_bitrate_without_reopening`, settled at the end of
            // the frame: a refused NVENC change drops the session.
            if takes_bitrate_in_place(&self.opened.0, |live| match live {
                LiveBitrate::QsvReset => self.qsv_refused,
                LiveBitrate::NvencReconfig => self.nvenc_refused,
                LiveBitrate::X264 => false,
            }) && (self.opened.0.as_str(), self.opened.2) == (desired.as_str(), self.fps)
                && self.opened.1 != self.bitrate
            {
                if LiveBitrate::of(&self.opened.0) == Some(LiveBitrate::NvencReconfig)
                    && !self.nvenc_reconfigures
                {
                    self.nvenc_refused = true;
                    self.dropped = true;
                    return None;
                }
                self.opened.1 = self.bitrate;
                self.failed_reopen = None;
                self.in_place += 1;
            }
            let opened = (self.opened.0.as_str(), self.opened.1, self.opened.2);
            let wanted = self
                .pacer
                .wanted(opened, (&desired, self.bitrate, self.fps), self.now);
            if !reopen_needed(
                opened,
                (&desired, wanted, self.fps),
                self.keyframe,
                self.failed_reopen.as_ref(),
                self.lane_clear,
            ) {
                return None;
            }
            self.recovery.starting(&desired);
            if reopen == Reopen::Opens {
                self.opened = (desired.clone(), self.bitrate, self.fps);
                self.pacer.opened(self.now);
                self.failed_reopen = None;
                self.keyframe = false;
                self.recovery.opened(&desired, &preferred);
                return Some(desired);
            }
            let stalled = reopen == Reopen::Stalls;
            if stalled && takes_codec_lock(&desired) {
                self.lane_clear = false;
            }
            let current = self.opened.0.clone();
            if !self
                .recovery
                .failed(stalled, &preferred, &current, self.now)
            {
                give_up_reopen(
                    &desired,
                    &current,
                    self.recovery.owed.is_some(),
                    &mut self.encoder_name,
                    &mut self.hevc_open_failed,
                );
                self.failed_reopen = Some((desired.clone(), self.bitrate, self.fps));
            }
            Some(desired)
        }

        fn later(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
        }
    }

    #[test]
    fn a_stuck_qsv_open_streams_on_x264_then_goes_back_to_qsv_once_the_lane_frees() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let mut recovery = StallRecovery::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // The pipeline's first frame: QSV's open hangs, and is given up on
        // at QSV's own limit.
        let preferred = "h264_qsv";
        assert_eq!(
            recovery.encoder_for_frame(preferred, at(0), lane_clear(lanes)),
            preferred
        );
        let (release, hang) = stuck_open();
        let error = open_in(lanes, preferred, Opening::First, hang).unwrap_err();
        assert!(is_open_stall(error.as_ref()), "{error}");
        assert!(
            error.to_string().contains("did not return within 15"),
            "{error}"
        );
        // NVENC and AMF are refused at once behind it; x264 gives a picture.
        let mut attempts = Vec::new();
        let (name, opened) =
            open_remaining_encoders((preferred, "stalled"), None, no_list, |name| {
                attempts.push(name.to_string());
                open_in(lanes, name, Opening::First, || {})
            })
            .unwrap();
        assert_eq!(attempts, ["h264_nvenc", "h264_amf", "libx264"]);
        assert_eq!((name, opened.as_str()), ("libx264", "libx264"));
        // The encode loop's calls for this fallback.
        assert!(recovery.failed(true, preferred, name, at(0)));
        assert!(!recovery.opened(name, preferred));
        // x264 streams while the QSV open is stuck, even after the first
        // wait is over.
        for ms in [0, 1_000, 2_000, 10_000] {
            assert_eq!(
                recovery.encoder_for_frame(preferred, at(ms), lane_clear(lanes)),
                "libx264",
                "at {ms} ms"
            );
        }
        // The stuck open returns. The next frame tries QSV again through
        // the reopen path, and it opens.
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        assert_eq!(
            recovery.encoder_for_frame(preferred, at(10_050), true),
            preferred
        );
        recovery.starting(preferred);
        assert_eq!(
            open_in(lanes, preferred, Opening::Reopen, || {}).unwrap(),
            preferred
        );
        assert!(
            recovery.opened(preferred, preferred),
            "the stream did not go back to QSV"
        );
        // QSV stays, and nothing is owed any more.
        assert_eq!(
            recovery.encoder_for_frame(preferred, at(99_000), true),
            preferred
        );
        assert!(recovery.owed.is_none());
        assert_eq!(recovery.tries, 0);
    }

    #[test]
    fn a_stalled_x265_open_is_tried_again_instead_of_dropping_hevc() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let mut recovery = StallRecovery::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // libx264 is preferred and the iPad decodes HEVC, so libx265 opens
        // first. It hangs and is given up on at its own, longer limit.
        let (release, hang) = stuck_open();
        let error = open_in(lanes, "libx265", Opening::First, hang).unwrap_err();
        assert!(is_open_stall(error.as_ref()), "{error}");
        assert!(
            error.to_string().contains("did not return within 20"),
            "{error}"
        );
        // The loop's HEVC arm: H.264 meanwhile, and HEVC is not given up.
        assert!(recovery.failed(true, "libx265", "libx264", at(0)));
        let desired = recovery.encoder_for_frame("libx265", at(20), lane_clear(lanes));
        assert_eq!(desired, "libx264");
        let opened = open_in(lanes, &desired, Opening::First, || {}).unwrap();
        assert!(!recovery.opened(&opened, "libx265"));
        // The lane frees before the first wait is over: still x264.
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        assert_eq!(
            recovery.encoder_for_frame("libx265", at(1_999), true),
            "libx264"
        );
        // Then HEVC is tried again and opens.
        assert_eq!(
            recovery.encoder_for_frame("libx265", at(2_000), true),
            "libx265"
        );
        recovery.starting("libx265");
        assert_eq!(
            open_in(lanes, "libx265", Opening::Reopen, || {}).unwrap(),
            "libx265"
        );
        assert!(recovery.opened("libx265", "libx265"));
        assert_eq!(
            recovery.encoder_for_frame("libx265", at(2_050), true),
            "libx265"
        );
    }

    #[test]
    fn a_reopen_of_a_live_hardware_session_is_given_up_on_sooner() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        // The old session goes on, frozen, while a reopen waits: 9 s for the
        // hardware encoders, against 15 s when nothing streams yet.
        for (name, opening, seconds) in [
            ("h264_qsv", Opening::Reopen, 9),
            ("hevc_nvenc", Opening::Reopen, 9),
            ("h264_amf", Opening::First, 15),
            ("libx265", Opening::Reopen, 20),
        ] {
            let (release, hang) = stuck_open();
            let error = open_in(lanes, name, opening, hang).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("did not return within {seconds}0")),
                "{name} {opening:?}: {error}"
            );
            release.send(()).unwrap();
            wait_for_clear_lane(lanes);
        }
        assert_eq!(
            open_limits("libopus", Opening::Reopen),
            crate::stall::encoder_open_limits("libopus")
        );
    }

    #[test]
    fn the_preferred_encoder_is_tried_at_most_three_times_a_pipeline() {
        let t0 = Instant::now();
        // NVENC's first open stalled and x264 streams: the loop's calls.
        let mut p = Pipeline::new("h264_nvenc", "libx264", t0);
        assert!(p.recovery.failed(true, "h264_nvenc", "libx264", t0));
        p.lane_clear = false;
        // Each try waits longer, and each hangs again. The driver returns
        // each stuck open eventually, so the lane frees between tries.
        for wait in [2_000, 8_000, 30_000] {
            let stalled_at = p.now;
            p.lane_clear = true;
            p.now = stalled_at + Duration::from_millis(wait - 1);
            assert_eq!(p.frame(Reopen::Opens), None, "before {wait} ms");
            p.now = stalled_at + Duration::from_millis(wait);
            assert_eq!(
                p.frame(Reopen::Stalls).as_deref(),
                Some("h264_nvenc"),
                "after {wait} ms"
            );
        }
        assert_eq!(p.recovery.tries, 3);
        // No fourth: x264 is the pipeline's encoder, as after a real error.
        assert!(p.recovery.owed.is_none());
        assert_eq!(p.encoder_name, "libx264");
        p.lane_clear = true;
        for hours in [1, 24] {
            p.later(hours * 3_600_000);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        // x264's own reopens never wait for the lane.
        p.lane_clear = false;
        p.fps = 30;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("libx264"));
        assert_eq!(p.recovery.tries, 3);
    }

    #[test]
    fn a_real_open_error_is_not_tried_again() {
        ffmpeg_next::init().unwrap();
        // A real FFmpeg failure is not a stall.
        let error = EncoderState::new(
            a_publisher(),
            "libx264",
            0,
            0,
            8_000_000,
            60,
            &mut EncoderInput::Yuv420,
            Opening::First,
            &mut || {},
        )
        .err()
        .expect("a 0x0 libx264 opened");
        assert!(!is_open_stall(error.as_ref()), "{error}");
        // A first open that fails for real owes nothing: the loop replaces
        // the preferred encoder with the fallback, as before.
        let mut recovery = StallRecovery::default();
        let now = Instant::now();
        assert!(!recovery.failed(false, "h264_amf", "libx264", now));
        assert!(!recovery.opened("libx264", "h264_amf"));
        assert!(recovery.owed.is_none());
        // After a stall, a try that fails for real ends the recovery, and
        // x264 becomes the pipeline's encoder.
        let mut p = Pipeline::new("h264_amf", "libx264", now);
        assert!(p.recovery.failed(true, "h264_amf", "libx264", now));
        p.later(2_000);
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_amf"));
        assert!(p.recovery.owed.is_none());
        assert_eq!(p.encoder_name, "libx264");
        for hours in [1, 24] {
            p.later(hours * 3_600_000);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        // A later stall of the fallback's own reopen does not bring tries back.
        assert!(!p.recovery.failed(true, "libx264", "libx264", p.now));
        assert!(p.recovery.owed.is_none());
    }

    #[test]
    fn an_hevc_session_whose_reopens_stall_takes_h264_after_three_tries() {
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        // An ABR step: the HEVC session's reopen stalls, and the session
        // streams on at its old bitrate.
        p.bitrate = 12_000_000;
        assert_eq!(p.frame(Reopen::Stalls).as_deref(), Some("hevc_nvenc"));
        // While the stuck open holds the lane, nothing else opens in it.
        for _ in 0..100 {
            p.later(16);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        // Each time the lane clears the bitrate reopen goes again, and
        // stalls again. Each counts as a try.
        for attempt in 1..=3 {
            p.later(1_000);
            p.lane_clear = true;
            assert_eq!(
                p.frame(Reopen::Stalls).as_deref(),
                Some("hevc_nvenc"),
                "try {attempt}"
            );
            assert_eq!(p.recovery.tries, attempt);
        }
        // Out of tries: nothing is owed, and HEVC is off for this client.
        assert!(p.recovery.owed.is_none());
        assert!(p.hevc_open_failed);
        // Not a fourth HEVC open, then or once the lane is clear: the next
        // frame with a clear lane reopens on H.264, at once and once.
        for _ in 0..100 {
            p.later(16);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        p.lane_clear = true;
        assert_eq!(p.frame(Reopen::Stalls).as_deref(), Some("h264_nvenc"));
        // That stalled as well. HEVC keeps streaming, and nothing is tried
        // again frame after frame, with or without the lane.
        for clear in [false, true] {
            p.lane_clear = clear;
            for _ in 0..100 {
                p.later(16);
                assert_eq!(p.frame(Reopen::Opens), None);
            }
        }
        assert_eq!(p.opened.0, "hevc_nvenc");
        // A new bitrate is a new reopen, once.
        p.bitrate = 10_000_000;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.frame(Reopen::Opens), None);
        assert_eq!(p.recovery.tries, 3);
    }

    #[test]
    fn a_real_error_in_a_try_of_hevc_takes_h264_at_once() {
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.bitrate = 12_000_000;
        assert_eq!(p.frame(Reopen::Stalls).as_deref(), Some("hevc_nvenc"));
        p.later(500);
        p.lane_clear = true;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("hevc_nvenc"));
        assert!(p.recovery.owed.is_none() && p.hevc_open_failed);
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        for _ in 0..100 {
            assert_eq!(p.frame(Reopen::Opens), None);
        }
    }

    #[test]
    fn hevc_turned_off_during_a_recovery_takes_effect_once_the_lane_is_clear() {
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.bitrate = 12_000_000;
        assert_eq!(p.frame(Reopen::Stalls).as_deref(), Some("hevc_nvenc"));
        // The user turns HEVC off (or an H.264-only iPad connects) while
        // the stuck open holds the lane: H.264 waits only for the lane.
        p.hevc_wanted = false;
        p.later(100);
        assert_eq!(p.frame(Reopen::Opens), None);
        p.later(400);
        p.lane_clear = true;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert!(p.recovery.owed.is_none());
        assert_eq!(p.frame(Reopen::Opens), None);

        // On x264 while libx265 is owed, HEVC off leaves nothing owed.
        let now = Instant::now();
        let mut p = Pipeline::new("libx264", "libx264", now);
        p.hevc_wanted = true;
        assert!(p.recovery.failed(true, "libx265", "libx264", now));
        p.lane_clear = false;
        p.hevc_wanted = false;
        assert_eq!(p.frame(Reopen::Opens), None);
        assert!(p.recovery.owed.is_none());
        p.lane_clear = true;
        p.later(60_000);
        assert_eq!(p.frame(Reopen::Opens), None);
    }

    #[test]
    fn an_hevc_reopen_that_failed_is_tried_again_after_hevc_is_turned_off_and_on() {
        // H.264 streams and the user turns HEVC on. The HEVC reopen fails,
        // and H.264 streams on without trying HEVC again.
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        p.hevc_wanted = true;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("hevc_nvenc"));
        assert!(p.hevc_open_failed);
        for _ in 0..100 {
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        // HEVC off, then on again, at the same bitrate and frame rate.
        p.hevc_wanted = false;
        assert_eq!(p.frame(Reopen::Opens), None);
        p.hevc_wanted = true;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("hevc_nvenc"));
        assert_eq!(p.frame(Reopen::Opens), None);
    }

    #[test]
    fn an_h264_downgrade_that_failed_is_tried_again_when_hevc_is_turned_off() {
        // HEVC streams. An ABR step's HEVC reopen fails, and so does the
        // H.264 reopen that follows: HEVC streams on at the old bitrate.
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.bitrate = 12_000_000;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("hevc_nvenc"));
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        for _ in 0..100 {
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        assert_eq!(p.opened.0, "hevc_nvenc");
        // The user turns HEVC off: the stream must leave HEVC.
        p.hevc_wanted = false;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.opened, ("h264_nvenc".to_string(), 12_000_000, 60));
        assert_eq!(p.frame(Reopen::Opens), None);
    }

    #[test]
    fn an_h264_only_client_after_a_failed_downgrade_gets_h264() {
        // HEVC streams and the user turns HEVC off. The H.264 reopen fails,
        // and HEVC streams on.
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.hevc_wanted = false;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        for _ in 0..100 {
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        assert_eq!(p.opened.0, "hevc_nvenc");
        // An iPad that decodes only H.264 connects: it gets H.264.
        p.session = Some(2);
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.frame(Reopen::Opens), None);
    }

    #[test]
    fn an_h264_only_client_gets_h264_when_the_downgrade_is_tried_again() {
        // HEVC streams and an iPad that decodes only H.264 connects. The
        // H.264 reopen fails for real: the iPad cannot decode what streams.
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.session = Some(2);
        p.client_hevc = false;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.opened.0, "hevc_nvenc");
        // It is tried again 2 s after the next frame, with no bitrate
        // change, and opens.
        for _ in 0..125 {
            p.later(16);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        p.later(16);
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.opened, ("h264_nvenc".to_string(), 15_000_000, 60));
        for _ in 0..1_000 {
            p.later(16);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
    }

    #[test]
    fn a_downgrade_for_an_h264_only_client_backs_off_to_every_8_s() {
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.session = Some(2);
        p.client_hevc = false;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        // A frame every 10 ms. Each try fails, and the next waits 2, 4, 8,
        // then 8 s again, counted from the frame after the failure.
        let mut tries = Vec::new();
        for frame in 1..=3_400 {
            p.later(10);
            if p.frame(Reopen::Fails).is_some() {
                tries.push(frame * 10);
            }
        }
        assert_eq!(tries, [2_010, 6_020, 14_030, 22_040, 30_050]);
        assert_eq!(p.opened.0, "hevc_nvenc");
        assert_eq!(p.recovery.tries, 0, "a real error is not a stall try");
        // An iPad that decodes HEVC connects instead: nothing is retried,
        // and the next H.264 failure is not either.
        p.session = Some(3);
        p.client_hevc = true;
        p.hevc_wanted = false;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        for _ in 0..3_000 {
            p.later(10);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
    }

    #[test]
    fn a_failed_downgrade_is_tried_once_when_the_client_leaves() {
        // HEVC streams to an H.264-only iPad whose H.264 reopen failed.
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.session = Some(2);
        p.client_hevc = false;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        // The iPad leaves before the retry: no client, a new negotiation,
        // one try. It fails too, and with nobody to decode, the HEVC
        // session streams on without further tries.
        p.later(1_000);
        p.session = None;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        for _ in 0..6_000 {
            p.later(10);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        assert_eq!(p.opened.0, "hevc_nvenc");
        // An iPad that wants HEVC comes back: HEVC streams on as it is.
        p.session = Some(3);
        p.client_hevc = true;
        p.hevc_wanted = true;
        for _ in 0..100 {
            p.later(10);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        // Had an H.264-only iPad come back, it would get H.264 at once.
        p.session = Some(4);
        p.client_hevc = false;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
    }

    #[test]
    fn a_recovery_that_ends_in_a_real_error_does_not_hold_a_new_preference() {
        // HEVC streams. An ABR step's HEVC reopen stalls; its try fails for
        // real, ending the recovery, and the H.264 reopen fails too.
        let mut p = Pipeline::new("h264_nvenc", "hevc_nvenc", Instant::now());
        p.bitrate = 12_000_000;
        assert_eq!(p.frame(Reopen::Stalls).as_deref(), Some("hevc_nvenc"));
        p.later(500);
        p.lane_clear = true;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("hevc_nvenc"));
        assert!(p.recovery.owed.is_none() && p.hevc_open_failed);
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        for _ in 0..100 {
            p.later(16);
            assert_eq!(p.frame(Reopen::Opens), None);
        }
        // HEVC off takes H.264, and HEVC on again tries HEVC, once each.
        p.hevc_wanted = false;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.frame(Reopen::Opens), None);
        p.hevc_wanted = true;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("hevc_nvenc"));
        assert_eq!(p.frame(Reopen::Opens), None);
        assert_eq!(p.recovery.tries, 3);
    }

    #[test]
    fn a_reopen_goes_ahead_as_soon_as_the_lane_clears_whenever_a_try_is_due() {
        // QSV streams, and reopens for a bitrate change since it refused
        // one in place. ABR steps stall its reopen, twice: the next tries
        // are due 2 s and then 8 s later. Each time the lane clears 1 s
        // after the stall, and a bitrate change reopens on the next frame.
        let mut p = Pipeline::new("h264_qsv", "h264_qsv", Instant::now());
        p.qsv_refused = true;
        for (bitrate, stalls) in [(10_000_000, true), (12_000_000, true), (14_000_000, false)] {
            p.bitrate = bitrate;
            let reopen = if stalls {
                Reopen::Stalls
            } else {
                Reopen::Opens
            };
            assert_eq!(p.frame(reopen).as_deref(), Some("h264_qsv"));
            if !stalls {
                break;
            }
            p.later(1_000);
            p.lane_clear = true;
        }
        assert_eq!(p.opened, ("h264_qsv".to_string(), 14_000_000, 60));
        assert!(p.recovery.owed.is_none());
        // A frame rate change and an AMF keyframe, the same way.
        let mut p = Pipeline::new("h264_amf", "h264_amf", Instant::now());
        p.fps = 30;
        assert_eq!(p.frame(Reopen::Stalls).as_deref(), Some("h264_amf"));
        p.fps = 60;
        p.keyframe = true;
        p.later(16);
        assert_eq!(p.frame(Reopen::Opens), None, "the lane is still stuck");
        p.later(1_000);
        p.lane_clear = true;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_amf"));
        assert!(p.recovery.owed.is_none());
    }

    /// Plays `steps` through the pipeline, a frame every 16 ms from its
    /// clock, until `end_ms`: at each offset in ms, a new ABR target, or
    /// `None` for an AMF keyframe reopen. The reopens, as (ms, bitrate).
    fn play(p: &mut Pipeline, steps: &[(u64, Option<u32>)], end_ms: u64) -> Vec<(u64, u32)> {
        let start = p.now;
        let mut steps = steps.iter().peekable();
        let mut reopens = Vec::new();
        for ms in (0..=end_ms).step_by(16) {
            p.now = start + Duration::from_millis(ms);
            while let Some((_, step)) = steps.next_if(|(at, _)| *at <= ms) {
                match step {
                    Some(bitrate) => p.bitrate = *bitrate,
                    None => p.keyframe = true,
                }
            }
            if p.frame(Reopen::Opens).is_some() {
                reopens.push((ms, p.opened.1));
            }
        }
        reopens
    }

    #[test]
    fn the_amd_laptops_last_50_seconds_never_reopen_amf_twice_within_a_second() {
        // The gaming laptop's h264_amf host log from 11-01 23:03:53.22Z,
        // the 50 s before its display froze, in ms from an AMF keyframe
        // reopen at 10 Mbps. ABR stepped 10 -> 8 -> 4 -> 6 -> 8 Mbps and
        // the iPad asked for two more keyframes. On the candidate the 7
        // reopens came at 0, 432, 14_368, 14_416, 29_936, 42_672 and 45_424
        // ms: each drop 48 to 432 ms after a keyframe reopen.
        let mut p = Pipeline::new("h264_amf", "h264_amf", Instant::now());
        p.opened.1 = 10_000_000;
        p.bitrate = 10_000_000;
        let steps = [
            (0, None),
            (422, Some(8_000_000)),
            (14_360, None),
            (14_409, Some(4_000_000)),
            (29_929, Some(6_000_000)),
            (42_663, None),
            (45_417, Some(8_000_000)),
        ];
        // Still 7, but each drop waits for the second after the keyframe
        // reopen before it, and the rises go at once.
        let reopens = play(&mut p, &steps, 51_622);
        assert_eq!(
            reopens,
            [
                (0, 10_000_000),
                (1_008, 8_000_000),
                (14_368, 8_000_000),
                (15_376, 4_000_000),
                (29_936, 6_000_000),
                (42_672, 6_000_000),
                (45_424, 8_000_000),
            ]
        );
        assert!(reopens
            .windows(2)
            .all(|pair| pair[1].0 - pair[0].0 >= 1_000));

        // ABR's steps alone, as on a PC whose encoder takes keyframe
        // requests: each reopens on the frame it arrives, as before.
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        p.opened.1 = 10_000_000;
        p.bitrate = 10_000_000;
        let steps: Vec<_> = steps.into_iter().filter(|(_, s)| s.is_some()).collect();
        assert_eq!(
            play(&mut p, &steps, 51_622),
            [
                (432, 8_000_000),
                (14_416, 4_000_000),
                (29_936, 6_000_000),
                (45_424, 8_000_000),
            ]
        );
    }

    #[test]
    fn a_drop_reopens_at_once_or_within_a_second_of_the_last_open() {
        // Quick Sync takes a new bitrate in place; see
        // `quick_sync_takes_every_bitrate_change_in_place_until_it_refuses_one`.
        for name in ["h264_nvenc", "h264_amf", "hevc_nvenc", "libx265"] {
            let h264 = match name {
                "hevc_nvenc" => "h264_nvenc",
                "libx265" => "libx264",
                other => other,
            };
            // Nothing opened in the last second: the same frame.
            let mut p = Pipeline::new(h264, name, Instant::now());
            assert_eq!(
                play(&mut p, &[(0, Some(10_000_000))], 5_000),
                [(0, 10_000_000)],
                "{name}"
            );
            // 100 ms after a frame rate reopen: 1 s after that reopen.
            let mut p = Pipeline::new(h264, name, Instant::now());
            p.fps = 30;
            let reopens = play(&mut p, &[(112, Some(10_000_000))], 5_000);
            assert_eq!(reopens, [(0, 15_000_000), (1_008, 10_000_000)], "{name}");
        }
    }

    #[test]
    fn a_burst_of_drops_reopens_once_at_the_newest_target() {
        // An AMF keyframe reopen, then three drops within the second.
        let mut p = Pipeline::new("h264_amf", "h264_amf", Instant::now());
        let steps = [
            (0, None),
            (200, Some(12_000_000)),
            (500, Some(10_000_000)),
            (800, Some(8_000_000)),
        ];
        assert_eq!(
            play(&mut p, &steps, 30_000),
            [(0, 15_000_000), (1_008, 8_000_000)]
        );
        // With no open just before it, the first drop goes at once and the
        // rest of the burst follows as one.
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        let steps = [
            (0, Some(12_000_000)),
            (300, Some(10_000_000)),
            (600, Some(8_000_000)),
        ];
        assert_eq!(
            play(&mut p, &steps, 30_000),
            [(0, 12_000_000), (1_008, 8_000_000)]
        );
    }

    #[test]
    fn a_rise_reopens_at_once() {
        // On a session open for long.
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        assert_eq!(
            play(&mut p, &[(0, Some(20_000_000))], 5_000),
            [(0, 20_000_000)]
        );
        // 112 ms after a frame rate reopen.
        let mut p = Pipeline::new("h264_amf", "h264_amf", Instant::now());
        p.fps = 30;
        assert_eq!(
            play(&mut p, &[(112, Some(20_000_000))], 5_000),
            [(0, 15_000_000), (112, 20_000_000)]
        );
        // While a drop waits for the second after an open, a rise back above
        // the session's bitrate reopens at once, at the newest target.
        let mut p = Pipeline::new("h264_amf", "h264_amf", Instant::now());
        let steps = [(0, None), (304, Some(10_000_000)), (608, Some(20_000_000))];
        assert_eq!(
            play(&mut p, &steps, 5_000),
            [(0, 15_000_000), (608, 20_000_000)]
        );
    }

    #[test]
    fn a_bitrate_the_user_sets_with_abr_off_applies_as_a_target() {
        // ETERNAL_ABR=0: the target is the user's Max bitrate. A rise
        // reopens on the frame it arrives, even right after an open; a
        // drop waits only for that second.
        let mut abr = crate::transport::abr::AbrController::new(8_000_000, false);
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        p.opened.1 = abr.current_bps();
        p.bitrate = abr.current_bps();
        p.fps = 30;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        let raised = abr.set_ceiling(20_000_000);
        assert!(raised.changed);
        p.later(100);
        p.bitrate = raised.target_bps;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.opened.1, 20_000_000);
        let lowered = abr.set_ceiling(10_000_000);
        assert!(lowered.changed);
        p.later(100);
        p.bitrate = lowered.target_bps;
        assert_eq!(play(&mut p, &[], 2_000), [(912, 10_000_000)]);
    }

    #[test]
    fn codec_and_frame_rate_changes_still_reopen_at_once_at_the_newest_target() {
        // A frame rate reopen, then a drop that waits for the second after
        // it. 112 ms later a frame rate change, an HEVC toggle or an AMF
        // keyframe reopens on the frame it arrives, at the waiting target.
        for change in ["fps", "codec", "keyframe"] {
            let name = if change == "keyframe" {
                "h264_amf"
            } else {
                "h264_nvenc"
            };
            let mut p = Pipeline::new(name, name, Instant::now());
            p.fps = 30;
            assert_eq!(p.frame(Reopen::Opens).as_deref(), Some(name));
            p.bitrate = 10_000_000;
            assert_eq!(play(&mut p, &[], 96), [], "{change}");
            p.later(16);
            match change {
                "fps" => p.fps = 60,
                "codec" => p.hevc_wanted = true,
                _ => p.keyframe = true,
            }
            let expected = if change == "codec" {
                "hevc_nvenc"
            } else {
                name
            };
            assert_eq!(
                p.frame(Reopen::Opens).as_deref(),
                Some(expected),
                "{change}"
            );
            assert_eq!(p.opened.1, 10_000_000, "{change}");
            assert_eq!(play(&mut p, &[], 60_000), [], "{change}");
        }
    }

    #[test]
    fn a_waiting_drop_is_applied_never_dropped() {
        // A drop waits for the second after a keyframe reopen; a second
        // keyframe reopen meanwhile takes it. A drop after that waits for
        // the second after that reopen, then reopens on its own.
        let mut p = Pipeline::new("h264_amf", "h264_amf", Instant::now());
        let steps = [
            (0, None),
            (304, Some(10_000_000)),
            (608, None),
            (704, Some(8_000_000)),
        ];
        assert_eq!(
            play(&mut p, &steps, 30_000),
            [(0, 15_000_000), (608, 10_000_000), (1_616, 8_000_000)]
        );
        // A drop that failed to reopen is not lost either: the next drop
        // reopens at once, the second after an open being long over.
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        p.bitrate = 10_000_000;
        assert_eq!(p.frame(Reopen::Fails).as_deref(), Some("h264_nvenc"));
        assert_eq!(play(&mut p, &[], 1_000), []);
        assert_eq!(
            play(&mut p, &[(0, Some(8_000_000))], 1_000),
            [(0, 8_000_000)]
        );
    }

    #[test]
    fn libx264_takes_every_bitrate_change_in_place_at_once() {
        // Rises and drops, some within a second of each other: each applies
        // on the frame it arrives, and none reopens.
        let t0 = Instant::now();
        let mut p = Pipeline::new("libx264", "libx264", t0);
        for (at, bitrate) in [
            (0, 12_000_000),
            (100, 10_000_000),
            (5_000, 15_000_000),
            (5_100, 12_000_000),
        ] {
            p.now = t0 + Duration::from_millis(at);
            p.bitrate = bitrate;
            assert_eq!(p.frame(Reopen::Opens), None, "at {at} ms");
            assert_eq!(p.opened.1, bitrate, "at {at} ms");
        }
        assert_eq!(p.in_place, 4);
        assert_eq!(play(&mut p, &[], 60_000), []);
    }

    #[test]
    fn quick_sync_takes_every_bitrate_change_in_place_until_it_refuses_one() {
        for name in ["libx264", "h264_qsv", "hevc_qsv"] {
            assert!(takes_bitrate_in_place(name, |_| false), "{name}");
        }
        for name in ["h264_amf", "hevc_amf", "libx265"] {
            assert!(!takes_bitrate_in_place(name, |_| false), "{name}");
        }
        assert!(!takes_bitrate_in_place("h264_qsv", |_| true));
        assert!(takes_bitrate_in_place("libx264", |_| true));
        // As libx264: rises and drops, some within a second of each other,
        // each on the frame it arrives, and no reopen. The field's worst PC
        // reopened Quick Sync 148 times, about 0.6 s of frozen picture each.
        let t0 = Instant::now();
        let mut p = Pipeline::new("h264_qsv", "h264_qsv", t0);
        for (at, bitrate) in [
            (0, 12_000_000),
            (100, 10_000_000),
            (5_000, 15_000_000),
            (5_100, 12_000_000),
        ] {
            p.now = t0 + Duration::from_millis(at);
            p.bitrate = bitrate;
            assert_eq!(p.frame(Reopen::Opens), None, "at {at} ms");
            assert_eq!(p.opened.1, bitrate, "at {at} ms");
        }
        assert_eq!(p.in_place, 4);
        // A frame rate change still reopens.
        p.fps = 30;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_qsv"));
        // Once a session refused a change, a change reopens, at most every
        // 5 s, rises too: here 5 s after that frame rate reopen, and 5 s
        // after the previous bitrate reopen.
        p.qsv_refused = true;
        let reopens = play(
            &mut p,
            &[
                (0, Some(10_000_000)),
                (1_000, Some(14_000_000)),
                (6_000, Some(8_000_000)),
                (6_500, Some(9_000_000)),
            ],
            15_000,
        );
        assert_eq!(reopens, [(5_008, 14_000_000), (10_016, 9_000_000)]);
        assert_eq!(p.in_place, 4);
    }

    #[test]
    fn a_quick_sync_bitrate_reopen_waits_5_s_for_either_direction() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut pacer = BitratePacer::default();
        pacer.opened(t0);
        let qsv = ("h264_qsv", 10_000_000, 60);
        assert_eq!(
            pacer.wanted(qsv, ("h264_qsv", 12_000_000, 60), at(1_000)),
            10_000_000
        );
        assert_eq!(
            pacer.wanted(qsv, ("h264_qsv", 8_000_000, 60), at(4_999)),
            10_000_000
        );
        assert_eq!(
            pacer.wanted(qsv, ("h264_qsv", 8_000_000, 60), at(5_000)),
            8_000_000
        );
        assert_eq!(
            pacer.wanted(qsv, ("h264_qsv", 12_000_000, 60), at(5_000)),
            12_000_000
        );
        // A frame rate or codec change goes ahead at the newest target.
        assert_eq!(
            pacer.wanted(qsv, ("h264_qsv", 12_000_000, 30), at(10)),
            12_000_000
        );
        assert_eq!(
            pacer.wanted(qsv, ("hevc_qsv", 12_000_000, 60), at(10)),
            12_000_000
        );
        // Other encoders keep #165's pacing: a rise at once, a drop 1 s on.
        let nvenc = ("h264_nvenc", 10_000_000, 60);
        assert_eq!(
            pacer.wanted(nvenc, ("h264_nvenc", 12_000_000, 60), at(10)),
            12_000_000
        );
        assert_eq!(
            pacer.wanted(nvenc, ("h264_nvenc", 8_000_000, 60), at(999)),
            10_000_000
        );
        assert_eq!(
            pacer.wanted(nvenc, ("h264_nvenc", 8_000_000, 60), at(1_000)),
            8_000_000
        );
    }

    /// A clock that stands still until the test moves it: the ms since the
    /// test began are in the returned atomic.
    fn paused_clock() -> (
        std::sync::Arc<std::sync::atomic::AtomicU64>,
        impl Fn() -> Instant + Clone + Send + 'static,
    ) {
        let start = Instant::now();
        let ms = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let read = std::sync::Arc::clone(&ms);
        (ms, move || {
            start + Duration::from_millis(read.load(Ordering::SeqCst))
        })
    }

    /// A fake hardware open of `name` in `lanes`, on `clock`, that hangs
    /// until the returned sender sends, then opens.
    fn hung_open<N: Fn() -> Instant>(
        lanes: &'static crate::stall::Lanes,
        name: &'static str,
        opening: Opening,
        clock: N,
    ) -> (
        std::sync::mpsc::Sender<()>,
        crate::stall::Pending<&'static str, N>,
    ) {
        let (release, hang) = stuck_open();
        let pending = crate::stall::start_in(
            lanes,
            crate::stall::Call::EncoderOpen,
            crate::stall::Wait {
                limits: open_limits(name, opening),
                slice: Duration::from_millis(1),
                now: clock,
            },
            move || {
                hang();
                name
            },
            crate::stall::no_hooks(),
        )
        .unwrap();
        (release, pending)
    }

    /// Waits for the pipeline's first open as the encode loop does, as
    /// `opening` says, each 1 ms heartbeat moving the paused clock 100 ms on.
    fn first_open_of<N: Fn() -> Instant>(
        pending: crate::stall::Pending<&'static str, N>,
        opening: Opening,
        ms: &std::sync::atomic::AtomicU64,
    ) -> Result<Result<&'static str, crate::stall::Stall>, crate::stall::Pending<&'static str, N>>
    {
        wait_or_park(pending, opening, &mut || {
            ms.fetch_add(100, Ordering::SeqCst);
        })
    }

    #[test]
    fn time_before_the_open_starts_counts_against_the_first_pictures_wait() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let (ms, clock) = paused_clock();
        let opening = Opening::Probe(clock() + FIRST_PICTURE_WAIT);
        // 2.2 s go by before the open's thread is running, as Windows once
        // took to start one on a loaded PC.
        ms.store(2_200, Ordering::SeqCst);
        let (release, pending) = hung_open(lanes, "h264_nvenc", opening, clock.clone());
        let Err(parked) = first_open_of(pending, opening, &ms) else {
            panic!("the hung open returned")
        };
        // Parked when the picture was due, 3 s after it was asked for, not
        // 3 s after the thread began.
        assert_eq!(ms.load(Ordering::SeqCst), 3_000);
        assert_eq!(parked.running_for(), Duration::from_millis(800));
        release.send(()).unwrap();
        drop(parked);
        wait_for_clear_lane(lanes);
        // Due before the open even starts: parked at once.
        ms.store(4_000, Ordering::SeqCst);
        let (release, pending) = hung_open(lanes, "h264_amf", opening, clock);
        let Err(parked) = wait_or_park(pending, opening, &mut || panic!("it waited")) else {
            panic!("returned")
        };
        assert_eq!(parked.running_for(), Duration::ZERO);
        release.send(()).unwrap();
        drop(parked);
        wait_for_clear_lane(lanes);
    }

    #[test]
    fn a_hung_first_open_leaves_the_picture_to_libx264_when_it_is_due() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let (ms, clock) = paused_clock();
        let ((parked, opened_late), lines) = logged(|| {
            let opening = Opening::Probe(clock() + FIRST_PICTURE_WAIT);
            let (release, pending) = hung_open(lanes, "h264_qsv", opening, clock.clone());
            let Err(mut parked) = first_open_of(pending, opening, &ms) else {
                panic!("the hung open returned")
            };
            // Given up waiting for when the first picture was due, 7 s
            // before the iPad's timeout; not given up on.
            let parked_at = parked.running_for();
            // libx264 needs no lane and opens at once. Every hardware open
            // is refused at once instead of waiting on FFmpeg's lock.
            assert_eq!(
                open_in(lanes, "libx264", Opening::First, || {}).unwrap(),
                "libx264"
            );
            for name in ["h264_nvenc", "h264_amf", "hevc_qsv", "libx265"] {
                let error = open_in(lanes, name, Opening::First, || {}).unwrap_err();
                assert!(is_open_stall(error.as_ref()), "{name}: {error}");
                assert!(error.to_string().contains("not started"), "{error}");
            }
            // The stream: libx264 while QSV opens.
            let t0 = Instant::now();
            let at = |ms: u64| t0 + Duration::from_millis(ms);
            let mut recovery = StallRecovery::default();
            recovery.outwaited("h264_qsv", "libx264", at(3_000));
            for ms in [3_000, 4_000, 5_000, 14_000] {
                assert_eq!(
                    recovery.encoder_for_frame("h264_qsv", at(ms), lane_clear(lanes)),
                    "libx264",
                    "at {ms} ms"
                );
            }
            // QSV opens at 4.4 s, the slowest open in the field, within
            // its 15 s limit: the stream takes that very session.
            ms.store(4_400, Ordering::SeqCst);
            assert!(parked.poll().is_none());
            release.send(()).unwrap();
            wait_for_clear_lane(lanes);
            let opened = parked.poll();
            assert!(recovery.opened("h264_qsv", "h264_qsv"));
            assert!(recovery.owed.is_none());
            assert_eq!(recovery.tries, 0);
            (parked_at, opened)
        });
        assert_eq!(parked, FIRST_PICTURE_WAIT);
        assert_eq!(opened_late, Some(Ok("h264_qsv")));
        assert!(
            !lines.iter().any(|line| line.contains("stall=encoder_open")),
            "{lines:?}"
        );
    }

    #[test]
    fn an_open_that_returns_before_the_first_picture_is_due_is_not_parked() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let (ms, clock) = paused_clock();
        let opening = Opening::Probe(clock() + FIRST_PICTURE_WAIT);
        let (release, pending) = hung_open(lanes, "h264_nvenc", opening, clock);
        // NVENC's slowest open in the field: 2.6 s. The clock stops there,
        // however long the hand-over takes on a loaded machine.
        let mut beats = 0;
        let mut released = false;
        let opened = wait_or_park(pending, opening, &mut || {
            beats += 1;
            if !released && ms.fetch_add(100, Ordering::SeqCst) + 100 >= 2_600 {
                release.send(()).unwrap();
                released = true;
            }
        });
        assert!(matches!(opened, Ok(Ok("h264_nvenc"))));
        assert!(lane_clear(lanes));
        // The watchdog's heartbeat ran meanwhile.
        assert!(beats >= 26, "{beats}");
        // A deadline already past (an earlier encoder of the fallback used
        // the wait up) parks at once; so does a background reopen.
        for behind in [false, true] {
            let (_ms, clock) = paused_clock();
            let opening = if behind {
                Opening::Behind
            } else {
                Opening::Probe(clock())
            };
            let (release, pending) = hung_open(lanes, "h264_amf", opening, clock);
            let Err(parked) = wait_or_park(pending, opening, &mut || panic!("it waited")) else {
                panic!("returned")
            };
            assert_eq!(parked.running_for(), Duration::ZERO);
            release.send(()).unwrap();
            drop(parked);
            wait_for_clear_lane(lanes);
        }
        // A reopen of a live session still waits, to its 9 s limit.
        let (ms, clock) = paused_clock();
        let (release, pending) = hung_open(lanes, "h264_qsv", Opening::Reopen, clock);
        let gave_up = wait_or_park(pending, Opening::Reopen, &mut || {
            ms.fetch_add(100, Ordering::SeqCst);
        });
        let Ok(Err(crate::stall::Stall::TimedOut { after, .. })) = gave_up else {
            panic!("not given up on at the reopen limit")
        };
        assert_eq!(after, Duration::from_secs(9));
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
    }

    #[test]
    fn a_first_open_hung_past_its_limit_is_tried_again_in_the_background() {
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let (ms, clock) = paused_clock();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut recovery = StallRecovery::default();
        let opening = Opening::Probe(clock() + FIRST_PICTURE_WAIT);
        let (release, pending) = hung_open(lanes, "h264_nvenc", opening, clock.clone());
        let Err(mut parked) = first_open_of(pending, opening, &ms) else {
            panic!("the hung open returned")
        };
        recovery.outwaited("h264_nvenc", "libx264", at(3_000));
        // Given up on at NVENC's 15 s limit, with the one stall line; the
        // lane stays taken until the driver returns.
        ms.store(15_000, Ordering::SeqCst);
        let (result, lines) = logged(|| parked.poll());
        assert!(matches!(
            result,
            Some(Err(crate::stall::Stall::TimedOut { .. }))
        ));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("stall=encoder_open after_ms=15000")),
            "{lines:?}"
        );
        assert!(!lane_clear(lanes));
        assert_eq!(
            recovery.encoder_for_frame("h264_nvenc", at(20_000), false),
            "libx264"
        );
        // The driver returns at 30 s. The try is due: it opens in the
        // background, so libx264 streams on instead of freezing for it.
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        let desired = recovery.encoder_for_frame("h264_nvenc", at(30_000), true);
        assert_eq!(desired, "h264_nvenc");
        assert!(opens_behind("libx264", &desired));
        assert_eq!(
            open_limits("h264_nvenc", Opening::Behind),
            crate::stall::encoder_open_limits("h264_nvenc")
        );
        recovery.starting(&desired);
        ms.store(30_000, Ordering::SeqCst);
        let (release, pending) = hung_open(lanes, "h264_nvenc", Opening::Behind, clock);
        let Err(mut trying) = wait_or_park(pending, Opening::Behind, &mut || {
            panic!("a background open waited")
        }) else {
            panic!("returned")
        };
        assert_eq!(
            recovery.encoder_for_frame("h264_nvenc", at(30_016), lane_clear(lanes)),
            "libx264"
        );
        ms.store(30_200, Ordering::SeqCst);
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        assert_eq!(trying.poll(), Some(Ok("h264_nvenc")));
        assert!(recovery.opened("h264_nvenc", "h264_nvenc"));
        assert!(recovery.owed.is_none());
    }

    #[test]
    fn only_a_switch_from_libx264_into_the_lane_opens_in_the_background() {
        for (current, wanted, behind) in [
            ("libx264", "h264_nvenc", true),
            ("libx264", "hevc_amf", true),
            ("libx264", "h264_qsv", true),
            ("libx264", "libx265", true),
            ("libx264", "libx264", false),
            ("h264_nvenc", "hevc_nvenc", false),
            ("h264_qsv", "h264_qsv", false),
            ("hevc_amf", "libx264", false),
            ("h264_videotoolbox", "hevc_videotoolbox", false),
        ] {
            assert_eq!(
                opens_behind(current, wanted),
                behind,
                "{current} -> {wanted}"
            );
        }
    }

    #[test]
    fn a_hardware_encoder_that_failed_is_remembered_at_its_size_for_the_launch() {
        use GpuVendor::{Amd, Intel, Nvidia};
        let hd = (1920, 1080);
        let publisher = a_publisher();
        let remembered = parking_lot::Mutex::new(LaunchFailures::default());
        let fail = |name: &str, size, cards: fn() -> Option<Vec<GpuVendor>>| {
            let error: Box<dyn std::error::Error + Send + Sync> = "refused".into();
            note_open_failure(
                publisher,
                (&remembered, 0),
                name,
                size,
                60,
                error.as_ref(),
                cards,
            );
        };
        fail("h264_nvenc", hd, || panic!("NVENC never reads the cards"));
        assert!(remembered.lock().earlier("h264_nvenc", hd, 60).is_some());
        // Another size, another encoder: tried.
        assert!(remembered
            .lock()
            .earlier("h264_nvenc", (2732, 2048), 60)
            .is_none());
        assert!(remembered.lock().earlier("hevc_nvenc", hd, 60).is_none());
        assert!(remembered.lock().any("_nvenc"));
        assert!(!remembered.lock().any("_amf"));
        // Software encoders are never left out.
        fail("libx264", hd, || panic!("read"));
        fail("libx265", hd, || panic!("read"));
        assert!(remembered.lock().earlier("libx264", hd, 60).is_none());
        assert!(remembered.lock().earlier("libx265", hd, 60).is_none());
        // AMF on a PC with an AMD card: its driver gets the note.
        fail("h264_amf", hd, || Some(vec![Nvidia, Amd]));
        assert_eq!(remembered.lock().vendors, [Amd]);
        // Quick Sync on a PC without an Intel card: no note, as that
        // failure is expected there. Still remembered.
        fail("h264_qsv", hd, || Some(vec![Nvidia, Amd]));
        assert_eq!(remembered.lock().vendors, [Amd]);
        assert!(remembered.lock().earlier("h264_qsv", hd, 60).is_some());
        // Unknown cards (DXGI listed some, not all): no note.
        fail("hevc_qsv", hd, || None);
        assert_eq!(remembered.lock().vendors, [Amd]);
        fail("h264_qsv", (1280, 720), || Some(vec![Intel]));
        assert_eq!(remembered.lock().vendors, [Amd, Intel]);
        // Each failure is kept once, and the cards are read once a vendor.
        fail("hevc_amf", hd, || panic!("read again"));
        fail("h264_nvenc", hd, || panic!("read"));
        assert_eq!(
            remembered
                .lock()
                .opens
                .iter()
                .filter(|(name, size, _)| name == "h264_nvenc" && *size == hd)
                .count(),
            1
        );
        let why = remembered.lock().earlier("h264_amf", hd, 60).unwrap();
        assert!(
            why.contains("h264_amf failed to open at 1920x1080 and 60 fps earlier in this launch"),
            "{why}"
        );
        assert!(why.contains("Restart"), "{why}");
    }

    #[test]
    fn an_encoder_refused_at_120_fps_is_still_opened_at_60() {
        ffmpeg_next::init().unwrap();
        // A nonexistent encoder with a hardware suffix always refuses,
        // without opening a real device or depending on its drivers.
        let encoder = "missing_nvenc";
        let failures = parking_lot::Mutex::new(LaunchFailures::default());
        let publisher = a_publisher();
        let tried = |fps, bitrate| {
            let error = open_session(
                publisher,
                (&failures, 0),
                encoder,
                1920,
                1080,
                bitrate,
                fps,
                &mut EncoderInput::Yuv420,
                Opening::First,
                &mut || {},
            )
            .err()
            .expect("the missing encoder cannot open");
            !error.to_string().contains("earlier in this launch")
        };
        assert!(tried(120, 8_000_000));
        assert!(!tried(120, 4_000_000));
        assert!(tried(60, 8_000_000));
        assert!(!tried(60, 4_000_000));
        assert_eq!(failures.lock().opens.len(), 2);
    }

    /// An open at 120 fps goes on in the background and is refused once the
    /// stream wants 30: 120 is what the card refused.
    #[test]
    fn an_open_refused_in_the_background_is_remembered_at_its_own_frame_rate() {
        if no_hevc_nvenc() {
            return;
        }
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        // Reserve a distinct size and take the result while the encode-loop
        // test lock is held, before another stream starts.
        let size = (96, 80);
        let mut refused = Vec::new();
        let shared = std::cell::OnceCell::new();
        let release = parking_lot::Mutex::new(None);
        stream_size_until(
            || size,
            nvenc_card(),
            |live| {
                live.target_fps.store(120, Ordering::SeqCst);
                let _ = shared.set(live.clone());
            },
            |name| {
                (name == "h264_nvenc").then(|| {
                    let (refuse, mut open) = parked_background_open(
                        lanes,
                        name,
                        ffmpeg_next::format::Pixel::YUV420P,
                        || {
                            Err(ffmpeg_next::Error::Other {
                                errno: libc::EINVAL,
                            })
                        },
                    );
                    open.args.size = size;
                    open.args.target_fps = 120;
                    *release.lock() = Some(refuse);
                    Err(still_opening(name, open))
                })
            },
            |encoder| {
                if encoder == "libx264" {
                    if let Some(refuse) = release.lock().take() {
                        let shared: &SharedControl = shared.get().expect("connected");
                        shared.target_fps.store(30, Ordering::SeqCst);
                        refuse.send(()).unwrap();
                    }
                }
                LAUNCH_FAILURES.lock().opens.retain(|(name, at, fps)| {
                    if name == "h264_nvenc" && *at == size {
                        refused.push(*fps);
                        false
                    } else {
                        true
                    }
                });
                !refused.is_empty()
            },
        );
        assert_eq!(refused, [120]);
    }

    #[test]
    fn an_encoder_that_failed_to_open_is_not_opened_again_or_logged_again() {
        ffmpeg_next::init().unwrap();
        crate::diagnostics::install_ffmpeg_logging();
        let failures = parking_lot::Mutex::new(LaunchFailures::default());
        // A real open that fails: Quick Sync on a PC without an Intel card
        // ("Error creating a MFX session"), or not in this FFmpeg build
        // (macOS). Both are the encoder's own failure.
        let open = |failures: &parking_lot::Mutex<LaunchFailures>| {
            logged(|| {
                open_session(
                    a_publisher(),
                    (failures, 0),
                    "h264_qsv",
                    1280,
                    720,
                    8_000_000,
                    60,
                    &mut EncoderInput::Yuv420,
                    Opening::First,
                    &mut || {},
                )
                .err()
                .map(|error| error.to_string())
            })
        };
        let (Some(first), first_lines) = open(&failures) else {
            eprintln!("Quick Sync opens on this PC; nothing to remember");
            return;
        };
        eprintln!("first open: {first}");
        assert!(failures
            .lock()
            .earlier("h264_qsv", (1280, 720), 60)
            .is_some());
        // Every pipeline after it: no open, no FFmpeg line, and the reason.
        for _ in 0..3 {
            let (again, lines) = open(&failures);
            let again = again.expect("opened");
            assert!(again.contains("earlier in this launch"), "{again}");
            assert!(
                !lines
                    .iter()
                    .any(|line| line.contains("ffmpeg") || line.contains("Opening encoder session")),
                "{lines:?}"
            );
        }
        eprintln!(
            "first open logged {} FFmpeg lines",
            first_lines
                .iter()
                .filter(|line| line.contains("ffmpeg"))
                .count()
        );
        // libx264 is never held back, and a Restart tries Quick Sync again.
        assert!(open_session(
            a_publisher(),
            (&failures, 0),
            "libx264",
            1280,
            720,
            8_000_000,
            60,
            &mut EncoderInput::Yuv420,
            Opening::First,
            &mut || {},
        )
        .is_ok());
        *failures.lock() = LaunchFailures::default();
        let (retried, _) = open(&failures);
        let retried = retried.expect("opened");
        assert!(!retried.contains("earlier in this launch"), "{retried}");
    }

    /// A background open in `lanes` of `name` at `pixel_format`, parked
    /// already, that hangs until the returned sender sends, then gives `open`.
    fn parked_background_open(
        lanes: &'static crate::stall::Lanes,
        name: &str,
        pixel_format: ffmpeg_next::format::Pixel,
        open: impl FnOnce() -> Result<ffmpeg_next::codec::encoder::video::Encoder, ffmpeg_next::Error>
            + Send
            + 'static,
    ) -> (std::sync::mpsc::Sender<()>, BackgroundOpen) {
        let (release, hang) = stuck_open();
        let mut pending = crate::stall::start_in(
            lanes,
            crate::stall::Call::EncoderOpen,
            crate::stall::Wait {
                limits: open_limits(name, Opening::Behind),
                slice: Duration::from_millis(1),
                now: Instant::now as fn() -> Instant,
            },
            move || {
                hang();
                open()
            },
            crate::stall::no_hooks(),
        )
        .unwrap();
        assert!(pending.park().is_none());
        let args = SessionArgs {
            encoder_name: name.to_string(),
            size: (64, 64),
            bitrate_bps: 8_000_000,
            target_fps: 60,
            pixel_format,
            legacy_pts: false,
        };
        (
            release,
            BackgroundOpen {
                pending,
                args,
                yuv_retry: false,
            },
        )
    }

    /// What an open that goes on in the background returns meanwhile.
    fn still_opening(name: &str, open: BackgroundOpen) -> Box<dyn std::error::Error + Send + Sync> {
        Box::new(StillOpening(
            name.to_string(),
            parking_lot::Mutex::new(Some(open)),
        ))
    }

    pub(crate) fn run_delayed_fallback(
        shared: SharedControl,
        generation: u64,
        preferred_open_pending: bool,
        before_publication: impl FnOnce(),
    ) -> bool {
        ffmpeg_next::init().unwrap();
        let (producer, consumer) = crate::capture::frame_slot();
        producer.publish(RawFrame {
            frame_number: 1,
            timestamp: Instant::now(),
            data: std::sync::Arc::new(crate::capture::frame_buffer(64 * 64 * 4)),
            width: 64,
            height: 64,
            cached: false,
            #[cfg(target_os = "macos")]
            surface: None,
        });
        producer.close();
        let (tx, mut rx) = mpsc::channel(NAL_CHANNEL_CAPACITY);
        let gpu = GpuInfo {
            encoder_name: "mpeg4".into(),
            ..GpuInfo::software_fallback()
        };
        let mut before_publication = Some(before_publication);
        static LANES: crate::stall::Lanes = crate::stall::Lanes::new();
        let mut release_background = None;
        run_encode_loop(
            consumer,
            tx,
            shared,
            gpu,
            generation,
            |name, width, height, bitrate, fps, input, how, progress| {
                if name == "mpeg4" {
                    if preferred_open_pending {
                        let (release, open) = parked_background_open(
                            &LANES,
                            name,
                            ffmpeg_next::format::Pixel::YUV420P,
                            real_yuv_encoder,
                        );
                        release_background = Some(release);
                        return Err(Box::new(StillOpening(
                            name.to_string(),
                            parking_lot::Mutex::new(Some(open)),
                        )));
                    }
                    return Err("test encoder could not open".into());
                }
                assert_eq!(name, "libx264");
                let state = EncoderState::new(
                    a_publisher(),
                    name,
                    width,
                    height,
                    bitrate,
                    fps,
                    input,
                    how,
                    progress,
                )?;
                before_publication.take().expect("the fallback opens once")();
                Ok(state)
            },
        )
        .unwrap();
        if let Some(release) = release_background {
            release.send(()).unwrap();
            wait_for_clear_lane(&LANES);
        }
        assert!(before_publication.is_none(), "the software fallback opened");
        rx.blocking_recv().is_some()
    }

    /// A real libx264 session at 64x64 YUV420P, opened on the call's thread
    /// as a hardware encoder would be.
    fn real_yuv_encoder() -> Result<ffmpeg_next::codec::encoder::video::Encoder, ffmpeg_next::Error>
    {
        yuv_encoder(encoder_options("libx264"))
    }

    fn yuv_encoder(
        options: ffmpeg_next::Dictionary,
    ) -> Result<ffmpeg_next::codec::encoder::video::Encoder, ffmpeg_next::Error> {
        let codec = ffmpeg_next::encoder::find_by_name("libx264").expect("libx264");
        let mut video = ffmpeg_next::codec::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        video.set_width(64);
        video.set_height(64);
        video.set_format(ffmpeg_next::format::Pixel::YUV420P);
        video.set_time_base(ffmpeg_next::Rational(1, 60));
        video.open_with(options)
    }

    #[test]
    fn a_bgra_open_that_fails_in_the_background_is_tried_again_at_yuv420_there() {
        use ffmpeg_next::format::Pixel;
        ffmpeg_next::init().unwrap();
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let refused = || {
            Err(ffmpeg_next::Error::Other {
                errno: libc::EINVAL,
            })
        };
        // NVENC's Automatic BGRA open outlived the first picture's wait, and
        // fails after it, as an NVENC that takes only YUV420 does.
        let (release, mut open) = parked_background_open(lanes, "h264_nvenc", Pixel::BGRA, refused);
        open.yuv_retry = true;
        let mut input = EncoderInput::Automatic;
        assert!(open
            .poll(a_publisher(), &mut input, |_| panic!(
                "tried again before it failed"
            ))
            .is_none());
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        // YUV420 is tried at once, in the background too, and the pipeline
        // keeps it; the BGRA failure is not handed back to be remembered.
        let mut retried_at = None;
        let mut yuv_release = None;
        let polled = open.poll(a_publisher(), &mut input, |args| {
            retried_at = Some((args.encoder_name.clone(), args.size, args.bitrate_bps));
            let (release, yuv) =
                parked_background_open(lanes, &args.encoder_name, Pixel::YUV420P, real_yuv_encoder);
            yuv_release = Some(release);
            Err(Box::new(StillOpening(
                args.encoder_name.clone(),
                parking_lot::Mutex::new(Some(yuv)),
            )))
        });
        assert!(polled.is_none(), "the BGRA failure was handed back");
        assert_eq!(
            retried_at,
            Some(("h264_nvenc".to_string(), (64, 64), 8_000_000))
        );
        assert_eq!(input, EncoderInput::Yuv420);
        assert_eq!(open.args.pixel_format, Pixel::YUV420P);
        assert!(open
            .poll(a_publisher(), &mut input, |_| panic!(
                "tried again while YUV420 opens"
            ))
            .is_none());
        // It opens: the stream takes that session.
        yuv_release.unwrap().send(()).unwrap();
        wait_for_clear_lane(lanes);
        let state = open
            .poll(a_publisher(), &mut input, |_| {
                panic!("YUV420 is tried once")
            })
            .expect("returned")
            .expect("the YUV420 open failed");
        assert_eq!(state.opened_encoder, "h264_nvenc");
        assert_eq!(state.frame.format(), Pixel::YUV420P);

        // When YUV420 fails too, that failure is handed back, to be
        // remembered for the launch.
        let (release, mut open) = parked_background_open(lanes, "h264_nvenc", Pixel::BGRA, refused);
        open.yuv_retry = true;
        let mut input = EncoderInput::Automatic;
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        let failed = open.poll(a_publisher(), &mut input, |_| {
            Err("h264_nvenc open failed at YUV420".into())
        });
        let error = failed.expect("returned").err().expect("it opened");
        assert!(error.to_string().contains("at YUV420"), "{error}");
        assert!(!is_open_stall(error.as_ref()));
        assert_eq!(input, EncoderInput::Yuv420);

        // A YUV420 open, or a picked BGRA, is not tried again; nor is a
        // stall, which says nothing about BGRA.
        let (release, mut open) = parked_background_open(lanes, "h264_nvenc", Pixel::BGRA, refused);
        let mut input = EncoderInput::Bgra;
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        let failed = open.poll(a_publisher(), &mut input, |_| {
            panic!("a picked BGRA was tried again")
        });
        assert!(failed.expect("returned").is_err());
        assert_eq!(input, EncoderInput::Bgra);
    }

    #[test]
    fn an_hevc_open_in_the_background_is_dropped_once_the_frame_wants_h264() {
        use ffmpeg_next::format::Pixel;
        ffmpeg_next::init().unwrap();
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        // An H.264 encoder whose H.265 sibling this FFmpeg build has.
        let Some(h264) = ["libx264", "h264_nvenc", "h264_videotoolbox"]
            .into_iter()
            .find(|name| {
                ffmpeg_next::encoder::find_by_name(hevc_variant_of(name).unwrap()).is_some()
            })
        else {
            eprintln!("no H.265 encoder in this FFmpeg build");
            return;
        };
        // The encode loop's negotiation, from the user's preference and the
        // client's decoding.
        let preferred = |hevc_enabled: bool, client_hevc: bool| {
            preferred_encoder(h264, hevc_enabled && client_hevc, false, &mut true)
        };
        let hevc = preferred(true, true);
        assert!(is_hevc_encoder(&hevc), "{hevc}");
        for change in ["an H.264-only client connected", "HEVC was turned off"] {
            let (release, open) =
                parked_background_open(lanes, &hevc, Pixel::YUV420P, real_yuv_encoder);
            let mut background = Some(Behind::first(open, 8_000_000));
            assert!(!drop_obsolete_background(
                &mut background,
                &preferred(true, true)
            ));
            assert!(background.is_some(), "{change}: dropped while wanted");
            let now = match change {
                "an H.264-only client connected" => preferred(true, false),
                _ => preferred(false, true),
            };
            assert_eq!(now, h264, "{change}");
            // The HEVC session opens meanwhile, ready to be taken.
            release.send(()).unwrap();
            wait_for_clear_lane(lanes);
            assert!(
                drop_obsolete_background(&mut background, &now),
                "{change}: the HEVC session would replace one the client decodes"
            );
            assert!(background.is_none(), "{change}");
        }
        // Still wanted, it is taken once it opens.
        let (release, open) =
            parked_background_open(lanes, &hevc, Pixel::YUV420P, real_yuv_encoder);
        let mut background = Some(Behind::first(open, 8_000_000));
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
        assert!(!drop_obsolete_background(&mut background, &hevc));
        let state = background
            .as_mut()
            .unwrap()
            .open
            .poll(a_publisher(), &mut EncoderInput::Yuv420, |_| {
                panic!("tried again")
            })
            .expect("returned")
            .expect("opened");
        assert_eq!(state.opened_encoder, hevc);
        // An H.264 open is kept when HEVC is turned on: the client decodes
        // it, and the stream reopens to HEVC from there.
        let (release, open) = parked_background_open(lanes, h264, Pixel::YUV420P, real_yuv_encoder);
        let mut background = Some(Behind::first(open, 8_000_000));
        assert!(!drop_obsolete_background(&mut background, &hevc));
        assert!(background.is_some());
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
    }

    #[test]
    fn the_reopen_line_says_why() {
        let nvenc = ("h264_nvenc", 60);
        let x264 = ("libx264", 60);
        assert_eq!(reopen_reason(nvenc, nvenc, false, false), "bitrate");
        assert_eq!(
            reopen_reason(nvenc, ("h264_nvenc", 30), false, false),
            "fps"
        );
        assert_eq!(
            reopen_reason(nvenc, ("hevc_nvenc", 60), false, false),
            "codec"
        );
        assert_eq!(reopen_reason(x264, nvenc, false, true), "recovery");
        assert_eq!(
            reopen_reason(x264, ("hevc_nvenc", 60), false, true),
            "recovery"
        );
        let amf = ("h264_amf", 60);
        assert_eq!(reopen_reason(amf, amf, true, false), "keyframe");
    }

    #[test]
    fn a_qsv_open_as_slow_as_the_slowest_seen_opens_on_qsv() {
        use crate::stall::{encoder_open_limits, no_hooks, run_in, Call, Lanes, Wait};
        use std::sync::atomic::AtomicU64;
        use std::sync::Arc;
        let lanes: &'static Lanes = Box::leak(Box::new(Lanes::new()));
        let out = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
        struct Sink(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let writer = Arc::clone(&out);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Sink(Arc::clone(&writer)))
            .finish();
        let mut recovery = StallRecovery::default();
        let now = Instant::now();
        let desired = recovery.encoder_for_frame("h264_qsv", now, lane_clear(lanes));
        // The open returns once the caller's clock reads 4.4 s, the slowest
        // QSV open in the field logs.
        let start = Instant::now();
        let reads = Arc::new(AtomicU64::new(0));
        let clock_reads = Arc::clone(&reads);
        crate::logging::prepare_log_capture();
        let opened = tracing::subscriber::with_default(subscriber, || {
            run_in(
                lanes,
                Call::EncoderOpen,
                Wait {
                    limits: encoder_open_limits(&desired),
                    slice: Duration::from_millis(1),
                    now: move || {
                        start
                            + Duration::from_millis(
                                100 * clock_reads.fetch_add(1, Ordering::SeqCst),
                            )
                    },
                },
                move || {
                    while reads.load(Ordering::SeqCst) < 44 {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    "h264_qsv"
                },
                || {},
                no_hooks(),
            )
        });
        assert_eq!(opened, Ok("h264_qsv"));
        assert!(!recovery.opened(&desired, "h264_qsv"));
        assert!(recovery.owed.is_none());
        assert!(lane_clear(lanes));
        let lines = String::from_utf8(out.lock().clone()).unwrap();
        assert!(!lines.contains("stall=encoder_open"), "{lines}");
        // Not even slow: the warning starts above the slowest open seen.
        assert!(!lines.contains("slow=encoder_open"), "{lines}");
    }

    #[test]
    fn hevc_software_does_not_block_behind_a_stuck_hardware_open() {
        use crate::stall::{no_hooks, run_in, Call, Lanes, Stall, Wait};
        use std::time::Duration;
        for name in ["h264_nvenc", "hevc_amf", "h264_qsv", "libx265"] {
            assert!(takes_codec_lock(name), "{name}");
        }
        for name in ["libx264", "h264_videotoolbox", "hevc_videotoolbox"] {
            assert!(!takes_codec_lock(name), "{name}");
        }
        let lanes: &'static Lanes = Box::leak(Box::new(Lanes::new()));
        // An NVENC open is stuck holding FFmpeg's lock.
        let start = Instant::now();
        let reads = std::sync::atomic::AtomicU64::new(0);
        let (release, released) = std::sync::mpsc::channel::<()>();
        let stuck = run_in(
            lanes,
            Call::EncoderOpen,
            Wait {
                limits: Call::EncoderOpen.limits(),
                slice: Duration::from_millis(1),
                now: move || {
                    start + Duration::from_millis(100 * reads.fetch_add(1, Ordering::SeqCst))
                },
            },
            move || {
                let _ = released.recv();
            },
            || {},
            no_hooks(),
        );
        assert!(matches!(stuck, Err(Stall::TimedOut { .. })));
        let context = |name: &str| {
            let codec = ffmpeg_next::encoder::find_by_name(name)?;
            let args = SessionArgs {
                encoder_name: name.to_string(),
                size: (64, 64),
                bitrate_bps: 1_000_000,
                target_fps: 60,
                pixel_format: ffmpeg_next::format::Pixel::YUV420P,
                legacy_pts: false,
            };
            Some(move || session_context(codec, &args))
        };
        // A reconnect asks for HEVC again: libx265 is refused at once
        // instead of waiting on the lock with no limit, and the encode loop
        // stays on H.264.
        if let Some(video) = context("libx265") {
            let started = Instant::now();
            let opened = now(open_encoder_on(
                lanes,
                video,
                "libx265",
                Opening::First,
                &mut || {},
            ));
            assert!(
                matches!(
                    opened,
                    Err(Stall::Refused {
                        call: Call::EncoderOpen
                    })
                ),
                "{:?}",
                opened.map(|r| r.map(|_| ()))
            );
            assert!(started.elapsed() < Duration::from_secs(1));
        }
        // libx264 opens meanwhile.
        let video = context("libx264").expect("libx264 is in every build");
        assert!(matches!(
            now(open_encoder_on(
                lanes,
                video,
                "libx264",
                Opening::First,
                &mut || {}
            )),
            Ok(Ok(_))
        ));
        let _ = release.send(());
    }

    #[test]
    fn startup_uses_software_only_after_all_other_hardware_fails() {
        for failed in ["h264_nvenc", "h264_amf", "h264_qsv"] {
            let mut attempts = Vec::new();
            let (selected, ()) = open_remaining_encoders((failed, "test"), None, no_list, |name| {
                attempts.push(name.to_string());
                if name == "libx264" {
                    Ok(())
                } else {
                    Err("device unavailable".into())
                }
            })
            .unwrap();
            assert_eq!(selected, "libx264");
            assert_eq!(attempts.len(), 3);
            assert!(!attempts.iter().any(|name| name == failed));
            assert_eq!(attempts.last().unwrap(), "libx264");
        }
        assert!(
            open_remaining_encoders::<()>(("h264_amf", "test"), None, no_list, |_| {
                Err("no encoder can open".into())
            })
            .is_err()
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_windows_backends_keep_their_software_fallback() {
        let mut attempts = Vec::new();
        let (selected, ()) =
            open_remaining_encoders(("h264_videotoolbox", "test"), None, no_list, |name| {
                attempts.push(name.to_string());
                Ok(())
            })
            .unwrap();
        assert_eq!(selected, "libx264");
        assert_eq!(attempts, ["libx264"]);
    }

    #[test]
    fn nvenc_and_quick_sync_take_a_bitrate_in_place_and_amf_and_x265_reopen() {
        use LiveBitrate::{NvencReconfig, QsvReset, X264};
        for (name, live) in [
            ("libx264", Some(X264)),
            ("h264_qsv", Some(QsvReset)),
            ("hevc_qsv", Some(QsvReset)),
            ("h264_nvenc", Some(NvencReconfig)),
            ("hevc_nvenc", Some(NvencReconfig)),
            ("h264_amf", None),
            ("hevc_amf", None),
            ("libx265", None),
            ("h264_videotoolbox", None),
        ] {
            assert_eq!(LiveBitrate::of(name), live, "{name}");
            assert_eq!(
                takes_bitrate_in_place(name, |_| false),
                live.is_some(),
                "{name}"
            );
        }
        // A refusal stops one kind only, and libx264 never refuses.
        let nvenc_refused = |live| live == NvencReconfig;
        assert!(!takes_bitrate_in_place("h264_nvenc", nvenc_refused));
        assert!(takes_bitrate_in_place("h264_qsv", nvenc_refused));
        assert!(takes_bitrate_in_place("libx264", |_| true));
        // The harness's NVENC: in place on a card that changes it live.
        let t0 = Instant::now();
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", t0);
        p.nvenc_refused = false;
        assert_eq!(
            play(
                &mut p,
                &[
                    (0, Some(12_000_000)),
                    (100, Some(20_000_000)),
                    (200, Some(8_000_000))
                ],
                5_000
            ),
            []
        );
        assert_eq!((p.in_place, p.opened.1), (3, 8_000_000));
    }

    #[test]
    fn an_nvenc_change_is_settled_by_its_reconfigure_and_never_by_an_idr() {
        let lines = |lines: &[&str]| {
            lines
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        // What FFmpeg 7.1.1's nvenc.c prints while it takes the change's
        // frame. A reconfigure that ran:
        assert!(nvenc_reconfigured(&lines(&[
            "[h264_nvenc @ 0x1] avg bitrate change: 8000000 -> 6000000",
            "[h264_nvenc @ 0x1] vbv buffer size change: 16000000 -> 12000000",
        ])));
        // One that failed: FFmpeg returns no error, so the line decides.
        assert!(!nvenc_reconfigured(&lines(&[
            "[h264_nvenc @ 0x1] avg bitrate change: 8000000 -> 6000000",
            "[h264_nvenc @ 0x1] failed to reconfigure nvenc: invalid param (8): ",
        ])));
        // A card that cannot change its bitrate live: FFmpeg skips it and
        // prints nothing, though the frame may come out as an IDR anyway,
        // forced or the GOP's own. Before, that IDR confirmed it.
        assert!(!nvenc_reconfigured(&[]));
        assert!(!nvenc_reconfigured(&lines(&[
            "[h264_nvenc @ 0x1] aspect ratio change (DAR): 16:9 -> 16:9"
        ])));
    }

    #[test]
    fn ffmpeg_verbose_lines_reach_only_the_watching_thread_and_are_not_logged() {
        ffmpeg_next::init().unwrap();
        crate::diagnostics::install_ffmpeg_logging();
        let say = |level: i32, text: &str| {
            let message = std::ffi::CString::new(format!("{text}\n")).unwrap();
            unsafe { ffmpeg_next::ffi::av_log(std::ptr::null_mut(), level, message.as_ptr()) };
        };
        let (kept, logged_lines) = logged(|| {
            let watch = crate::diagnostics::FfmpegWatch::start();
            say(
                ffmpeg_next::ffi::AV_LOG_VERBOSE,
                "avg bitrate change: 1 -> 2",
            );
            say(ffmpeg_next::ffi::AV_LOG_WARNING, "a warning while watching");
            // Another thread's verbose line meanwhile is not kept here.
            let other = std::thread::spawn(move || {
                say(
                    ffmpeg_next::ffi::AV_LOG_VERBOSE,
                    "another thread's verbose line",
                );
            });
            other.join().unwrap();
            let kept = watch.finish();
            // After the watch, verbose lines are dropped again.
            say(ffmpeg_next::ffi::AV_LOG_VERBOSE, "verbose after the watch");
            kept
        });
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept[0].contains("avg bitrate change: 1 -> 2"), "{kept:?}");
        assert!(kept[1].contains("a warning while watching"), "{kept:?}");
        // The warning is logged as always; no verbose line ever is.
        assert!(
            logged_lines
                .iter()
                .any(|line| line.contains("a warning while watching")),
            "{logged_lines:?}"
        );
        assert!(
            !logged_lines
                .iter()
                .any(|line| line.contains("verbose") || line.contains("avg bitrate change")),
            "{logged_lines:?}"
        );
        // A watch never touches FFmpeg's own level, which other threads
        // read as they log.
        assert_eq!(
            unsafe { ffmpeg_next::ffi::av_log_get_level() },
            ffmpeg_next::ffi::AV_LOG_VERBOSE
        );
    }

    #[test]
    fn a_refused_nvenc_change_reopens_at_the_new_bitrate_even_with_abr_off() {
        // ETERNAL_ABR=0: the target is the user's Max bitrate, and nothing
        // changes it again for as long as the user leaves it. A change NVENC
        // did not take must not leave the session on the old bitrate.
        let mut abr = crate::transport::abr::AbrController::new(8_000_000, false);
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        p.nvenc_refused = false;
        p.nvenc_reconfigures = false;
        p.opened.1 = abr.current_bps();
        p.bitrate = abr.current_bps();
        let raised = abr.set_ceiling(20_000_000);
        assert!(raised.changed);
        p.bitrate = raised.target_bps;
        // The frame it went in with: refused, the session is dropped.
        assert_eq!(p.frame(Reopen::Opens), None);
        assert!(p.nvenc_refused && p.dropped);
        // The next frame opens one at the new bitrate.
        p.later(16);
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.opened.1, 20_000_000);
        assert_eq!(p.in_place, 0);
        // From then on its changes reopen, as after a Quick Sync refusal.
        let lowered = abr.set_ceiling(10_000_000);
        p.later(2_000);
        p.bitrate = lowered.target_bps;
        assert_eq!(p.frame(Reopen::Opens).as_deref(), Some("h264_nvenc"));
        assert_eq!(p.opened.1, 10_000_000);
        // A card that reconfigures takes the same changes in place.
        let mut p = Pipeline::new("h264_nvenc", "h264_nvenc", Instant::now());
        p.nvenc_refused = false;
        for bitrate in [20_000_000, 10_000_000] {
            p.bitrate = bitrate;
            assert_eq!(p.frame(Reopen::Opens), None);
            assert_eq!(p.opened.1, bitrate);
        }
        assert_eq!(p.in_place, 2);
    }

    /// Native, where NVENC opens: a bitrate change on the open session takes
    /// effect with no new session, FFmpeg's reconfigure confirms each one,
    /// including on a GOP's own IDR (frames 120 and 240) and on a frame that
    /// forces an IDR (250), and the stream decodes throughout. Skips
    /// elsewhere.
    #[test]
    fn nvenc_changes_its_bitrate_on_the_open_session() {
        ffmpeg_next::init().unwrap();
        let Ok(mut state) = EncoderState::new(
            a_publisher(),
            "h264_nvenc",
            1280,
            720,
            8_000_000,
            60,
            &mut EncoderInput::Yuv420,
            Opening::First,
            &mut || {},
        ) else {
            eprintln!("skipping: h264_nvenc does not open here");
            return;
        };
        let context = unsafe { state.encoder.as_ptr() };
        let codec = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap();
        let mut decoder = ffmpeg_next::codec::Context::new_with_codec(codec)
            .decoder()
            .video()
            .unwrap();
        let mut decoded = ffmpeg_next::frame::Video::empty();
        let mut decoded_frames = 0;
        let mut sizes = [0usize; 3];
        let mut keyframes = Vec::new();
        let mut random = 1u32;
        let mut confirmed = Vec::new();
        for number in 0..360u64 {
            let change = match number {
                120 => Some(1_000_000),
                240 => Some(8_000_000),
                250 => Some(6_000_000),
                _ => None,
            };
            if let Some(bitrate) = change {
                assert!(state.update_bitrate_without_reopening("h264_nvenc", plain(bitrate, 60)));
                assert_eq!(
                    state.bitrate_change.take(),
                    Some(Unconfirmed {
                        live: LiveBitrate::NvencReconfig
                    })
                );
            }
            for value in state.frame.data_mut(0) {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *value = (random >> 24) as u8;
            }
            state.frame.data_mut(1).fill(128);
            state.frame.data_mut(2).fill(128);
            state.frame.set_pts(Some(number as i64 * 1_000_000 / 60));
            state.frame.set_kind(if number == 250 {
                ffmpeg_next::picture::Type::I
            } else {
                ffmpeg_next::picture::Type::None
            });
            let watch = change.map(|_| crate::diagnostics::FfmpegWatch::start());
            state.encoder.send_frame(&state.frame).unwrap();
            loop {
                match state.encoder.receive_packet(&mut state.packet) {
                    Ok(()) => {
                        let out = state.packet.pts().unwrap();
                        if state.packet.is_key() {
                            keyframes.push(out * 60 / 1_000_000);
                        }
                        if number % 120 >= 60 {
                            sizes[(number / 120) as usize] += state.packet.size();
                        }
                        decoder.send_packet(&state.packet).unwrap();
                        loop {
                            match decoder.receive_frame(&mut decoded) {
                                Ok(()) => decoded_frames += 1,
                                Err(error) if is_eagain(&error) => break,
                                Err(error) => panic!("decode failed: {error}"),
                            }
                        }
                    }
                    Err(error) if is_eagain(&error) => break,
                    Err(error) => panic!("encode failed: {error}"),
                }
            }
            if let Some(watch) = watch {
                let lines = watch.finish();
                assert!(nvenc_reconfigured(&lines), "frame {number}: {lines:?}");
                confirmed.push(number);
            }
        }
        eprintln!("NVENC sizes {sizes:?}, keyframes at {keyframes:?}, confirmed {confirmed:?}");
        assert_eq!(confirmed, [120, 240, 250]);
        assert_eq!(decoded_frames, 360);
        assert_eq!(unsafe { state.encoder.as_ptr() }, context);
        assert!(
            sizes[1] * 2 < sizes[0],
            "lower bitrate was not applied: {sizes:?}"
        );
        assert!(
            sizes[2] > sizes[1] * 2,
            "higher bitrate was not applied: {sizes:?}"
        );
    }

    /// Every picture the session counts on comes.
    fn plain(bitrate: u32, fps: u32) -> Ask {
        Ask {
            bitrate,
            fps,
            real: bitrate,
        }
    }

    #[test]
    fn a_session_opened_for_120_carries_60_only_where_it_follows() {
        let fine = |_| false;
        for name in ["h264_nvenc", "hevc_nvenc"] {
            for (fps, carried) in [(120, false), (90, true), (60, true), (59, false)] {
                assert_eq!(carries(name, 120, fps, fine), carried, "{name} {fps}");
            }
            // More than it opened for is beyond its level.
            assert!(!carries(name, 60, 120, fine));
            // A card that refused a bitrate opens again, as before.
            assert!(!carries(name, 120, 60, |_| true));
        }
        assert!(carries("libx264", 120, 60, fine));
        for name in ["h264_amf", "hevc_amf", "libx265", "h264_qsv"] {
            assert!(!carries(name, 120, 60, fine), "{name}");
        }
        assert_eq!(scaled(15_000_000, 120, 60), 30_000_000);
        assert_eq!(scaled(30_000_000, 60, 120), 15_000_000);
        // Whatever comes, no more than the limit goes out, and the buffer is
        // that of what goes out.
        for (planned, bitrate) in [
            (60, 30_000_000),
            (75, 24_000_000),
            (90, 20_000_000),
            (105, 17_142_857),
            (120, 15_000_000),
        ] {
            let ask = Ask::of("h264_nvenc", 120, 15_000_000, (120, planned), fine);
            let expected = Ask {
                bitrate,
                fps: 120,
                real: 15_000_000,
            };
            assert_eq!(ask, expected, "{planned}");
        }
        // The others, and a card that refused, open again at what is offered.
        for (name, refused) in [("h264_amf", false), ("h264_nvenc", true)] {
            let ask = Ask::of(name, 120, 15_000_000, (60, 60), |_| refused);
            assert_eq!(ask, plain(15_000_000, 60), "{name}");
        }
    }

    /// The encode loop with Smoother: a screen with 120 pictures a second,
    /// then a film, then a game that reaches 85, then the screen again. The
    /// pictures carry their times, so this takes no longer than encoding.
    #[test]
    fn smoother_shares_the_bitrate_among_the_pictures_that_come() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        #[derive(Clone)]
        struct Lines(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        const BPS: u32 = 8_000_000;
        ffmpeg_next::init().unwrap();
        let _alone = crate::supervisor::ENCODE_LOOP_TEST.lock();
        let _audio = crate::audio::STATS_TEST_LOCK.lock();
        let shared = SharedControl::new(0, BPS);
        // With nobody connected for 5 s, the loop would let go of its encoder
        // and of the picture this waits for.
        crate::transport::test_hevc_session(&shared);
        shared.hevc_enabled.store(false, Ordering::SeqCst);
        shared.running.store(true, Ordering::SeqCst);
        shared.target_fps.store(120, Ordering::SeqCst);
        shared
            .picture
            .lock()
            .choose(Some(crate::picture::Picture::Smoother));
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let previous = PIPELINE_STATS.lock().clone();
        PIPELINE_STATS.lock().mark_pipeline_started();
        let (producer, consumer) = crate::capture::frame_slot();
        let (tx, mut rx) = mpsc::channel(NAL_CHANNEL_CAPACITY);
        let lines = Lines(Arc::default());
        let (written, stage_shared) = (lines.clone(), shared.clone());
        let stage = std::thread::spawn(move || {
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || written.clone())
                .finish();
            let mut opened = Vec::new();
            tracing::subscriber::with_default(subscriber, || {
                run_encode_loop(
                    consumer,
                    tx,
                    stage_shared,
                    GpuInfo::software_fallback(),
                    generation,
                    |name, width, height, bitrate, fps, input, how, progress| {
                        opened.push((name.to_string(), bitrate, fps));
                        EncoderState::new(
                            a_publisher(),
                            name,
                            width,
                            height,
                            bitrate,
                            fps,
                            input,
                            how,
                            progress,
                        )
                    },
                )
                .unwrap();
            });
            opened
        });
        let clock = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (mut at, mut number) = (Instant::now(), 0);
        let mut shown = Vec::new();
        for (per_second, planned) in [(120, 120), (60, 60), (85, 90), (120, 120)] {
            for _ in 0..per_second * 8 {
                at += Duration::from_secs(1) / per_second;
                number += 1;
                producer.publish(RawFrame {
                    frame_number: number,
                    timestamp: at,
                    data: Arc::new(crate::capture::frame_buffer(64 * 64 * 4)),
                    width: 64,
                    height: 64,
                    cached: false,
                    #[cfg(target_os = "macos")]
                    surface: None,
                });
                let encoded = clock.block_on(async {
                    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await
                });
                if !matches!(encoded, Ok(Some(_))) {
                    producer.close();
                    panic!("picture {number} was not encoded");
                }
            }
            assert_eq!(shared.advertised_fps(), planned, "{per_second} come");
            shown.push(PIPELINE_STATS.lock().bitrate_bps);
        }
        producer.close();
        let opened = stage.join().unwrap();
        *PIPELINE_STATS.lock() = previous;
        let counted = shared.sharp_text.encoded_so_far();
        assert_eq!(u64::from(counted), number, "to tell a slow PC");
        assert!(shared.sharp_text.worked_so_far() > std::time::Duration::ZERO);
        assert_eq!(opened, [("libx264".to_string(), BPS, 120)]);
        assert!(shown.iter().all(|bps| bps.abs_diff(BPS) <= 1), "{shown:?}");
        let lines = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        let asked: Vec<_> = lines
            .lines()
            .filter_map(|line| line.split_once("Updated software encoder bitrate "))
            .map(|(_, change)| change)
            .collect();
        assert_eq!(
            asked,
            [
                "from=8000000 to=16000000 goes_out=8000000",
                "from=16000000 to=10666666 goes_out=8000000",
                "from=10666666 to=8000000 goes_out=8000000",
            ]
        );
    }

    /// The encode loop with Smoother and an encoder that opens again for
    /// another rate: half the pictures the second screen shows come. It rests,
    /// and the next time the iPad's own pixels are given up instead.
    #[test]
    fn too_few_pictures_for_smoother_give_up_the_ipad_s_own_pixels() {
        use std::sync::Arc;
        use std::time::Duration;
        const OWN: (u32, u32) = (2266, 1488);
        const NAME: &str = "libx265";
        ffmpeg_next::init().unwrap();
        if ffmpeg_next::encoder::find_by_name(NAME).is_none() {
            eprintln!("no {NAME} in this FFmpeg build");
            return;
        }
        let _alone = crate::supervisor::ENCODE_LOOP_TEST.lock();
        let _audio = crate::audio::STATS_TEST_LOCK.lock();
        let shared = SharedControl::new(0, 8_000_000);
        // With nobody connected for 5 s, the loop would let go of its encoder
        // and of the picture this waits for.
        crate::transport::test_hevc_session(&shared);
        shared.hevc_enabled.store(false, Ordering::SeqCst);
        shared.running.store(true, Ordering::SeqCst);
        shared.target_fps.store(120, Ordering::SeqCst);
        *shared.encoder_override.lock() = Some(NAME.into());
        shared
            .picture
            .lock()
            .choose(Some(crate::picture::Picture::Smoother));
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let previous = PIPELINE_STATS.lock().clone();
        PIPELINE_STATS.lock().mark_pipeline_started();
        let (producer, consumer) = crate::capture::frame_slot();
        let (tx, mut rx) = mpsc::channel(NAL_CHANNEL_CAPACITY);
        let stage_shared = shared.clone();
        let stage = std::thread::spawn(move || {
            run_encode_loop(
                consumer,
                tx,
                stage_shared,
                GpuInfo::software_fallback(),
                generation,
                |name, width, height, bitrate, fps, input, how, progress| {
                    // The quicker one, under its name.
                    let mut state = EncoderState::new(
                        a_publisher(),
                        "libx264",
                        width,
                        height,
                        bitrate,
                        fps,
                        input,
                        how,
                        progress,
                    )?;
                    state.opened_encoder = name.to_string();
                    Ok(state)
                },
            )
            .unwrap();
        });
        let clock = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let sharp = &shared.sharp_text;
        sharp.stands(Some(OWN));
        let (mut at, mut number, mut rested) = (Instant::now(), 0, 0);
        while !sharp.gave_up(OWN) {
            for _ in 0..60 {
                at += Duration::from_secs(1) / 60;
                number += 1;
                crate::sharp_text::count(&shared, 2, 0);
                producer.publish(RawFrame {
                    frame_number: number,
                    timestamp: at,
                    data: Arc::new(crate::capture::frame_buffer(64 * 64 * 4)),
                    width: 64,
                    height: 64,
                    cached: false,
                    #[cfg(target_os = "macos")]
                    surface: None,
                });
                let encoded = clock.block_on(async {
                    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await
                });
                if !matches!(encoded, Ok(Some(_))) {
                    producer.close();
                    panic!("picture {number} was not encoded");
                }
            }
            sharp.look(shared.effective_fps(), 120, at);
            if shared.effective_fps() == 60 {
                rested += 1;
                at += Duration::from_secs(120);
                shared.picture.lock().reported(at);
            }
            assert!(number < 60 * 120, "rested {rested} times");
        }
        assert_eq!((rested, shared.effective_fps()), (1, 120));
        producer.close();
        stage.join().unwrap();
        *PIPELINE_STATS.lock() = previous;
    }

    /// Native, for measurements: what a session of each encoder in
    /// `ETERNAL_MEASURE_ENCODERS` (libx264 unless set) spends while 120
    /// pictures a second come, then 60, then 60 with twice the bitrate
    /// asked for, then 120 again, next to a session opened at 60.
    /// Prints a MEASURE line for each: Mbit/s, keyframes and the slowest
    /// picture of each part.
    /// `cargo test -p eternal-host --lib what_a_session_spends -- --ignored --nocapture`
    #[test]
    #[ignore = "native: measures real encoders"]
    fn what_a_session_spends_when_fewer_pictures_come() {
        ffmpeg_next::init().unwrap();
        const BPS: u32 = 15_000_000;
        let names = std::env::var("ETERNAL_MEASURE_ENCODERS").unwrap_or("libx264".into());
        for name in names.split(',') {
            for (opened, parts) in [
                (60, &[(60, BPS)][..]),
                (120, &[(120, BPS), (60, BPS), (60, 2 * BPS), (120, BPS)][..]),
            ] {
                let mut state = match EncoderState::new(
                    a_publisher(),
                    name,
                    1920,
                    1080,
                    BPS,
                    opened,
                    &mut EncoderInput::Yuv420,
                    Opening::First,
                    &mut || {},
                ) {
                    Ok(state) => state,
                    Err(error) => {
                        eprintln!("MEASURE {name} does not open here: {error}");
                        break;
                    }
                };
                let mut random = 1u32;
                let mut pts = 0i64;
                for &(fps, bitrate) in parts {
                    let real = scaled(bitrate, fps, opened);
                    let live = bitrate == state.opened_bitrate
                        || state.update_bitrate_without_reopening(
                            name,
                            Ask {
                                bitrate,
                                fps: opened,
                                real,
                            },
                        );
                    let (mut bytes, mut keys, mut slowest) = (0, 0, 0u128);
                    for number in 0..6 * fps {
                        for value in state.frame.data_mut(0).chunks_mut(4) {
                            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            value.fill(96 + (random >> 26) as u8);
                        }
                        state.frame.data_mut(1).fill(128);
                        state.frame.data_mut(2).fill(128);
                        pts += 1_000_000 / i64::from(fps);
                        state.frame.set_pts(Some(pts));
                        let began = Instant::now();
                        state.encoder.send_frame(&state.frame).unwrap();
                        while state.encoder.receive_packet(&mut state.packet).is_ok() {
                            // The last 4 s: a new rate has settled.
                            if number >= 2 * fps {
                                bytes += state.packet.size();
                                keys += usize::from(state.packet.is_key());
                            }
                        }
                        slowest = slowest.max(began.elapsed().as_millis());
                    }
                    eprintln!(
                        "MEASURE {name} opened at {opened}: {fps} a second, asked {} Mbit/s, live {live}: {:.1} Mbit/s, {keys} keyframes in 4 s, slowest picture {slowest} ms",
                        bitrate / 1_000_000,
                        bytes as f64 * 8.0 / 4e6,
                    );
                }
            }
        }
    }

    /// How a test opens NVENC: on CUDA, or on Direct3D with these options
    /// instead of its own.
    #[cfg(windows)]
    type OnCard = Option<&'static [(&'static str, &'static str)]>;

    #[cfg(windows)]
    fn nvenc_session(
        name: &str,
        size: (u32, u32),
        bitrate_bps: u32,
        target_fps: u32,
        on: OnCard,
    ) -> EncoderState {
        let args = SessionArgs {
            encoder_name: name.to_string(),
            size,
            bitrate_bps,
            target_fps,
            pixel_format: ffmpeg_next::format::Pixel::BGRA,
            legacy_pts: false,
        };
        let codec = ffmpeg_next::encoder::find_by_name(name).unwrap();
        let context = session_context(codec, &args).unwrap();
        let encoder = match on {
            Some(instead) => {
                let mut options = nvenc::options(name);
                for (key, value) in instead {
                    options.set(key, value);
                }
                nvenc::open_on_direct3d(context, options, crate::gpu::nvidia_card())
            }
            None => context.open_with(encoder_options(name)),
        };
        EncoderState::opened(a_publisher(), Ok(encoder), &args).unwrap()
    }

    /// Small text on white, and a page that scrolls through it.
    #[cfg(windows)]
    fn a_page_of_text(row: usize, rows: usize) -> Vec<u8> {
        let mut page = vec![255u8; row * rows];
        let mut random = 7u32;
        for top in (0..rows - 12).step_by(16) {
            for left in (8..row / 4 - 8).step_by(7) {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // One in eight is a space.
                if random >> 29 == 0 {
                    continue;
                }
                for dot in 0..45 {
                    if random.rotate_left(dot) & 5 == 5 {
                        let (x, y) = (left + dot as usize % 5, top + dot as usize / 5);
                        page[row * y + 4 * x..][..3].copy_from_slice(&[24, 24, 24]);
                    }
                }
            }
        }
        page
    }

    /// Native, on a PC with NVENC: sessions on Direct3D against one on CUDA
    /// with the same pictures at `ETERNAL_MEASURE_BITRATE` (15000000): strong
    /// colours, and text that stands, scrolls down, stands and scrolls back.
    /// Prints for each what goes out and how close the decoded pictures are
    /// to the source, and fails if what the app opens looks worse.
    /// `cargo test -p eternal-host --lib nvenc_on_direct3d_looks -- --ignored --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore = "native: needs NVENC"]
    fn nvenc_on_direct3d_looks_as_on_cuda() {
        use crate::graphics_memory::{asked, asked_size, in_use};
        ffmpeg_next::init().unwrap();
        const PICTURES: usize = 96;
        let bitrate: u32 = asked("ETERNAL_MEASURE_BITRATE", "15000000")
            .parse()
            .unwrap();
        let name = asked("ETERNAL_MEASURE_ENCODER", "h264_nvenc");
        let id = if is_hevc_encoder(&name) {
            ffmpeg_next::codec::Id::HEVC
        } else {
            ffmpeg_next::codec::Id::H264
        };
        let (width, height) = asked_size();
        let row = width as usize * 4;
        let size = row * height as usize;
        let page = a_page_of_text(row, height as usize + 24 * 40);
        let text = |number: usize| {
            let down = match number % 96 {
                0..24 => 0,
                n @ 24..48 => n - 24,
                48..72 => 24,
                n => 96 - n,
            };
            page[row * down * 40..][..size].to_vec()
        };
        let colours = |number: usize| {
            let mut data = vec![255u8; size];
            for (index, pixel) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (index % width as usize, index / width as usize);
                let bars = [
                    [32, 32, 32],
                    [0, 0, 255],
                    [0, 255, 0],
                    [255, 0, 0],
                    [0, 255, 255],
                    [255, 255, 255],
                    [200, 120, 40],
                    [90, 60, 200],
                ];
                pixel[..3].copy_from_slice(&bars[(x + 8 * number + y / 270 * 240) / 240 % 8]);
            }
            data
        };
        let mut scaler =
            input::conversion_context(ffmpeg_next::format::Pixel::YUV420P, width, height, 4)
                .unwrap()
                .unwrap();
        let mut worse = Vec::new();
        for (shown, sources) in [
            ("colours", (0..PICTURES).map(colours).collect::<Vec<_>>()),
            ("text", (0..PICTURES).map(text).collect()),
        ] {
            if !asked("ETERNAL_MEASURE_SHOWN", "colours text").contains(shown) {
                continue;
            }
            let wanted: Vec<_> = sources
                .iter()
                .map(|source| {
                    let mut frame = ffmpeg_next::frame::Video::new(
                        ffmpeg_next::format::Pixel::YUV420P,
                        width,
                        height,
                    );
                    input::convert_packed_bgra(&mut scaler, source, row, &mut frame).unwrap();
                    frame
                })
                .collect();
            let mut on_cuda = None;
            for (how, on) in [
                ("CUDA", None),
                ("Direct3D as opened", Some(&[][..])),
                ("Direct3D, 1 reference", Some(&[("dpb_size", "1")][..])),
                ("Direct3D, 2 references", Some(&[("dpb_size", "2")][..])),
                ("Direct3D, 3 references", Some(&[("dpb_size", "3")][..])),
                ("Direct3D, 4 references", Some(&[("dpb_size", "4")][..])),
                (
                    "Direct3D, the driver's references",
                    Some(&[("dpb_size", "0")][..]),
                ),
            ] {
                let mut state = nvenc_session(&name, (width, height), bitrate, 60, on);
                let mut decoder = ffmpeg_next::codec::Context::new_with_codec(
                    ffmpeg_next::decoder::find(id).unwrap(),
                )
                .decoder()
                .video()
                .unwrap();
                let mut decoded = ffmpeg_next::frame::Video::empty();
                let (mut stream, mut seen) = (Vec::new(), 0usize);
                // By plane: each picture's PSNR, and the mean difference.
                let mut close: [Vec<f64>; 3] = Default::default();
                let mut shift = [0f64; 3];
                for number in 0..=PICTURES {
                    if let Some(source) = sources.get(number) {
                        state.convert(source, row).unwrap();
                        state.frame.set_pts(Some(number as i64 * 16_667));
                        state.encoder.send_frame(&state.frame).unwrap();
                        state.encoder.receive_packet(&mut state.packet).unwrap();
                        stream.extend_from_slice(state.packet.data().unwrap());
                        decoder.send_packet(&state.packet).unwrap();
                    } else {
                        decoder.send_eof().unwrap();
                    }
                    while decoder.receive_frame(&mut decoded).is_ok() {
                        for plane in 0..3 {
                            let source = &wanted[seen];
                            let (w, h) = (decoded.plane_width(plane), decoded.plane_height(plane));
                            let (mut squares, mut sum) = (0u64, 0i64);
                            for y in 0..h as usize {
                                let a = &decoded.data(plane)[y * decoded.stride(plane)..];
                                let b = &source.data(plane)[y * source.stride(plane)..];
                                for (a, b) in a[..w as usize].iter().zip(&b[..w as usize]) {
                                    let off = i64::from(*a) - i64::from(*b);
                                    squares += (off * off) as u64;
                                    sum += off;
                                }
                            }
                            let of = f64::from(w * h);
                            let error = squares.max(1) as f64 / of;
                            close[plane].push(10.0 * (255.0 * 255.0 / error).log10());
                            shift[plane] += sum as f64 / of / PICTURES as f64;
                        }
                        seen += 1;
                    }
                }
                assert_eq!(seen, PICTURES, "{name}: every picture comes out");
                let mean = |all: &[f64]| all.iter().sum::<f64>() / all.len() as f64;
                let psnr = [0, 1, 2].map(|plane: usize| mean(&close[plane]));
                let part = |from: usize| mean(&close[0][from..from + 24]);
                eprintln!(
                    "MEASURE {name}, {shown}, {how}: {} MB, {:.1} Mbit/s, PSNR {psnr:.1?}, brightness by quarter {:.1?}, colours off by {shift:.2?}",
                    in_use()
                        .iter()
                        .map(|card| card.dedicated as u32)
                        .max()
                        .unwrap(),
                    stream.len() as f64 * 8.0 * 60.0 / PICTURES as f64 / 1e6,
                    [0, 24, 48, 72].map(part),
                );
                let Some((before, off, bytes)) = &on_cuda else {
                    on_cuda = Some((psnr, shift, stream));
                    continue;
                };
                eprintln!("MEASURE the same bytes as on CUDA: {}", stream == *bytes);
                if how == "Direct3D as opened" {
                    for plane in 0..3 {
                        if psnr[plane] < before[plane] - 0.5
                            || (shift[plane] - off[plane]).abs() > 0.5
                        {
                            worse.push(format!("{shown}, plane {plane}"));
                        }
                    }
                }
            }
        }
        assert!(worse.is_empty(), "{name} looks worse: {worse:?}");
    }

    /// Native, for measurements: what a session of `ETERNAL_MEASURE_ENCODER`
    /// (h264_nvenc unless set) keeps on the graphics card at
    /// `ETERNAL_MEASURE_SIZE` (2732x2048), and how long a picture takes, with
    /// 60 a second or `ETERNAL_MEASURE_FPS`, then the same with a program
    /// beside it that keeps the card busy, then ten more sessions, one after
    /// the other, to see whether anything stays. `ETERNAL_MEASURE_ON` is
    /// `app` (as the app opens it), or for NVENC `cuda`, `one` (Direct3D with
    /// one input picture) or `two`.
    /// `cargo test -p eternal-host --lib what_a_session_keeps -- --ignored --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore = "native: measures a real encoder"]
    fn what_a_session_keeps_on_the_graphics_card() {
        use crate::graphics_memory::{asked, asked_size, busy_card, print, times};
        ffmpeg_next::init().unwrap();
        crate::diagnostics::install_ffmpeg_logging();
        let name = asked("ETERNAL_MEASURE_ENCODER", "h264_nvenc");
        let on = asked("ETERNAL_MEASURE_ON", "app");
        let fps: u32 = asked("ETERNAL_MEASURE_FPS", "60").parse().unwrap();
        let (width, height) = asked_size();
        let row = width as usize * 4;
        // Noise that moves by a few rows from one picture to the next.
        let mut random = 1u32;
        let mut noise = vec![0u8; row * (height as usize + 64)];
        for block in noise.chunks_mut(16) {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            block.fill(96 + (random >> 26) as u8);
        }
        const BPS: u32 = 40_000_000;
        let open = || {
            let started = Instant::now();
            let on = match on.as_str() {
                "cuda" => None,
                "one" => Some(&[][..]),
                "two" => Some(&[("surfaces", "2")][..]),
                _ => {
                    let state = EncoderState::new(
                        a_publisher(),
                        &name,
                        width,
                        height,
                        BPS,
                        fps,
                        &mut EncoderInput::Automatic,
                        Opening::First,
                        &mut || {},
                    );
                    return (state.unwrap(), started.elapsed());
                }
            };
            let state = nvenc_session(&name, (width, height), BPS, fps, on);
            (state, started.elapsed())
        };
        let encode = |state: &mut EncoderState, pictures: u32| {
            let mut took = Vec::new();
            let mut due = Instant::now();
            for number in 0..pictures {
                let rows = &noise[row * (number as usize % 16 * 4)..];
                let started = Instant::now();
                state.convert(rows, row).unwrap();
                let pts = state.next_pts(started, u64::from(number));
                state.frame.set_pts(Some(pts));
                let sending = Instant::now();
                state.send_frame(pts, started, u64::from(number)).unwrap();
                while state.encoder.receive_packet(&mut state.packet).is_ok() {}
                took.push(sending.elapsed());
                due += Duration::from_secs(1) / fps;
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            took
        };
        print("nothing yet");
        let (mut state, took) = open();
        print(&format!(
            "{name} {width}x{height} on {on}, open in {} ms",
            took.as_millis()
        ));
        let took = encode(&mut state, 5 * fps);
        print(&format!(
            "after {} pictures at {fps}, each in {}",
            took.len(),
            times(took)
        ));
        let took = busy_card(|| encode(&mut state, 5 * fps));
        eprintln!("MEASURE with a busy card, each in {}", times(took));
        drop(state);
        print("closed");
        for _ in 0..10 {
            encode(&mut open().0, 10);
        }
        print("after ten more sessions");
    }

    /// Native, on a PC with NVENC and another card: NVENC refuses to open on
    /// one that is not NVIDIA's, so a wrong card leads to CUDA and never to a
    /// black picture.
    #[cfg(windows)]
    #[test]
    #[ignore = "native: needs NVENC"]
    fn nvenc_does_not_open_on_another_makers_card() {
        ffmpeg_next::init().unwrap();
        let args = SessionArgs {
            encoder_name: "h264_nvenc".into(),
            size: (1280, 720),
            bitrate_bps: 8_000_000,
            target_fps: 60,
            pixel_format: ffmpeg_next::format::Pixel::BGRA,
            legacy_pts: false,
        };
        let codec = ffmpeg_next::encoder::find_by_name("h264_nvenc").unwrap();
        let cards = crate::graphics_memory::vendors();
        eprintln!("MEASURE the cards' makers: {cards:x?}");
        assert!(crate::gpu::nvidia_card().is_some());
        let opens = |card| {
            let context = session_context(codec, &args).unwrap();
            nvenc::open_on_direct3d(context, nvenc::options("h264_nvenc"), card).is_ok()
        };
        for (card, vendor) in cards.iter().enumerate() {
            assert_eq!(opens(Some(card as u32)), *vendor == 0x10de, "card {card}");
        }
        assert!(!opens(None));
    }

    /// Native, on a PC with NVENC: the real encode stage while its session on
    /// Direct3D fails to open, or fails after 30 pictures: it goes on with
    /// NVENC on CUDA, with a keyframe, and says so once.
    /// `ETERNAL_FAULT_DIRECT3D=open` or `=30`, each in its own process:
    /// `cargo test -p eternal-host --lib nvenc_goes_back_to_cuda -- --ignored --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore = "native: needs NVENC"]
    fn nvenc_goes_back_to_cuda_and_the_stream_goes_on() {
        let at_open = nvenc::fault_after().is_none();
        let mut stage = NativeStage::start();
        // Without an iPad the encoder is put away after 5 s.
        while stage.started.elapsed() < Duration::from_secs(4) {
            stage.publish();
        }
        let sent = stage.number as usize;
        let packets = stage.packets.lock().clone();
        let keyframes = stage.keyframes.lock().clone();
        let text = stage.finish();
        let longest = packets.windows(2).map(|pair| pair[1] - pair[0]).max();
        eprintln!(
            "MEASURE {} packets of {sent} pictures, longest gap {longest:?}, keyframes at {keyframes:?}",
            packets.len()
        );
        // Capture replaces what the encoder does not fetch while it opens.
        assert!(packets.len() + 12 > sent, "{text}");
        assert!(longest.unwrap() < Duration::from_secs(1), "{longest:?}");
        let (said, sessions) = if at_open {
            ("did not open on Direct3D", 1)
        } else {
            ("NVENC failed on Direct3D", 2)
        };
        assert_eq!(text.matches(said).count(), 1, "{text}");
        assert_eq!(text.matches("Encoder opened").count(), sessions, "{text}");
        assert!(!text.contains("libx264"), "{text}");
    }

    #[test]
    fn software_bitrate_changes_preserve_decoding_and_reduce_packet_size() {
        ffmpeg_next::init().unwrap();
        let mut state = EncoderState::new(
            a_publisher(),
            "libx264",
            640,
            360,
            8_000_000,
            60,
            &mut EncoderInput::Yuv420,
            Opening::First,
            &mut || {},
        )
        .unwrap();
        let context = unsafe { state.encoder.as_ptr() };
        let codec = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap();
        let mut decoder = ffmpeg_next::codec::Context::new_with_codec(codec)
            .decoder()
            .video()
            .unwrap();
        let mut decoded = ffmpeg_next::frame::Video::empty();
        let mut decoded_frames = 0;
        let mut sizes = [0usize; 3];
        let mut random = 1u32;
        for number in 0..360 {
            if number == 120 || number == 240 {
                let bitrate = if number == 120 { 1_000_000 } else { 8_000_000 };
                assert!(state.update_bitrate_without_reopening("libx264", plain(bitrate, 60)));
            }
            // Changing noise forces rate control to work at both targets.
            for value in state.frame.data_mut(0) {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *value = (random >> 24) as u8;
            }
            state.frame.data_mut(1).fill(128);
            state.frame.data_mut(2).fill(128);
            state.frame.set_pts(Some(number as i64 * 1_000_000 / 60));
            state.encoder.send_frame(&state.frame).unwrap();
            loop {
                match state.encoder.receive_packet(&mut state.packet) {
                    Ok(()) => {
                        if number % 120 >= 60 {
                            sizes[number / 120] += state.packet.size();
                        }
                        decoder.send_packet(&state.packet).unwrap();
                        loop {
                            match decoder.receive_frame(&mut decoded) {
                                Ok(()) => {
                                    assert_eq!(
                                        decoded.pts(),
                                        Some(decoded_frames * 1_000_000 / 60)
                                    );
                                    assert_eq!((decoded.width(), decoded.height()), (640, 360));
                                    decoded_frames += 1;
                                }
                                Err(error) if is_eagain(&error) => break,
                                Err(error) => panic!("decode failed: {error}"),
                            }
                        }
                    }
                    Err(error) if is_eagain(&error) => break,
                    Err(error) => panic!("encode failed: {error}"),
                }
            }
        }
        assert_eq!(decoded_frames, 360);
        assert_eq!(unsafe { state.encoder.as_ptr() }, context);
        assert!(
            sizes[1] * 2 < sizes[0],
            "lower bitrate was not applied: {sizes:?}"
        );
        assert!(
            sizes[2] > sizes[1] * 2,
            "higher bitrate was not applied: {sizes:?}"
        );
        // The buffer is half a second of what goes out, also from the open on.
        state.size_buffer(Ask {
            real: 4_000_000,
            ..plain(8_000_000, 120)
        });
        let buffer = unsafe { (*state.encoder.as_ptr()).rc_buffer_size };
        assert_eq!(buffer, 2_000_000);
        // FPS and codec changes must still use the existing reopen path.
        assert!(!state.update_bitrate_without_reopening("libx264", plain(4_000_000, 120)));
        assert!(!state.update_bitrate_without_reopening("libx265", plain(4_000_000, 60)));
        for name in ["h264_amf", "hevc_amf", "libx265"] {
            state.opened_encoder = name.to_string();
            assert!(!state.update_bitrate_without_reopening(name, plain(4_000_000, 60)));
        }
        // NVENC takes it in place, with the two-second VBV a session opened
        // at it gets, to be confirmed by the IDR its reconfigure forces.
        state.opened_encoder = "h264_nvenc".to_string();
        assert!(state.update_bitrate_without_reopening("h264_nvenc", plain(5_000_000, 60)));
        assert_eq!(state.opened_bitrate, 5_000_000);
        assert_eq!(
            unsafe { (*state.encoder.as_ptr()).rc_buffer_size },
            10_000_000
        );
        // Half as many pictures at twice the bitrate keep that buffer.
        assert!(state.update_bitrate_without_reopening(
            "h264_nvenc",
            Ask {
                bitrate: 10_000_000,
                fps: 60,
                real: 5_000_000
            }
        ));
        assert_eq!(state.opened_bitrate, 10_000_000);
        assert_eq!(
            unsafe { (*state.encoder.as_ptr()).rc_buffer_size },
            10_000_000
        );
        assert_eq!(
            state.bitrate_change,
            Some(Unconfirmed {
                live: LiveBitrate::NvencReconfig
            })
        );
        state.bitrate_change = None;
        // Quick Sync takes it in place, to be confirmed by its next frame.
        state.opened_encoder = "h264_qsv".to_string();
        assert!(state.bitrate_change.is_none());
        assert!(state.update_bitrate_without_reopening("h264_qsv", plain(4_000_000, 60)));
        assert_eq!(state.opened_bitrate, 4_000_000);
        assert_eq!(
            state.bitrate_change,
            Some(Unconfirmed {
                live: LiveBitrate::QsvReset
            })
        );
        assert!(!state.update_bitrate_without_reopening("h264_qsv", plain(4_000_000, 60)));
    }

    #[test]
    fn hevc_variants_cover_every_supported_encoder() {
        assert_eq!(hevc_variant_of("h264_nvenc"), Some("hevc_nvenc"));
        assert_eq!(hevc_variant_of("h264_amf"), Some("hevc_amf"));
        assert_eq!(hevc_variant_of("h264_qsv"), Some("hevc_qsv"));
        assert_eq!(
            hevc_variant_of("h264_videotoolbox"),
            Some("hevc_videotoolbox")
        );
        assert_eq!(hevc_variant_of("libx264"), Some("libx265"));
        assert_eq!(hevc_variant_of("mystery_codec"), None);
    }

    /// Automatic's BGRA open failing on NVENC opens YUV420P at once and keeps
    /// it for later opens; a picked input, a stall, or a YUV420P open that
    /// fails is not tried again.
    /// NVENC failing over to Quick Sync streams from the Intel card: the
    /// NVIDIA card detection chose is unused and is not woken for iPads.
    #[test]
    fn an_encoder_open_publishes_the_card_to_wake() {
        let shared = SharedControl::new(0, 8_000_000);
        let publisher = Publisher::live(&shared);
        let gpu = GpuInfo {
            encoder_name: "h264_nvenc".to_string(),
            adapter_index: 1,
            ..GpuInfo::software_fallback()
        };
        note_encoder_opened(publisher, "h264_nvenc", 60, &gpu, None);
        assert_eq!(*shared.wake_adapter.lock(), Some(1));
        note_encoder_opened(publisher, "h264_qsv", 60, &gpu, None);
        assert_eq!(*shared.wake_adapter.lock(), None, "a cross-vendor fallback");
        note_encoder_opened(publisher, "libx264", 60, &gpu, Some(OnProcessor::StandsIn));
        assert_eq!(*shared.wake_adapter.lock(), None, "the CPU");
        assert!(publisher.stats.lock().using_software_fallback);
        note_encoder_opened(publisher, "hevc_nvenc", 60, &gpu, None);
        assert_eq!(*shared.wake_adapter.lock(), Some(1), "back on the card");
        assert!(!publisher.stats.lock().using_software_fallback);
    }

    #[test]
    fn a_stale_encoder_open_cannot_replace_the_live_codec_or_wake_adapter() {
        use eternal_wire::v2::control::CODEC_HEVC;

        let shared = SharedControl::new(0, 8_000_000);
        let live = Publisher::live(&shared);
        let gpu = GpuInfo {
            encoder_name: "h264_nvenc".to_string(),
            adapter_index: 1,
            ..GpuInfo::software_fallback()
        };

        note_encoder_opened(live, "hevc_nvenc", 60, &gpu, None);
        note_encoder_opened(
            live.replaced(),
            "libx264",
            60,
            &gpu,
            Some(OnProcessor::StandsIn),
        );

        assert_eq!(shared.active_codec.load(Ordering::SeqCst), CODEC_HEVC);
        assert_eq!(*shared.wake_adapter.lock(), Some(1));
        let stats = live.stats.lock();
        assert_eq!(stats.codec_name, "HEVC (NVENC)");
        assert_eq!(stats.active_encoder, "hevc_nvenc");
        assert!(!stats.using_software_fallback);
    }

    /// The driver takes seconds to refuse an NVENC open, and the pipeline
    /// it was for is over by then: the notice belongs to the next one.
    #[test]
    fn a_retired_nvenc_open_leaves_the_live_notice_alone() {
        let live = a_publisher();
        let error = ffmpeg_next::Error::Other {
            errno: libc::ENOSYS,
        };
        let old_card = || vec![nvidia_adapter(0x1180)];
        note_nvidia_driver(live.replaced(), "h264_nvenc", error, old_card);
        assert_eq!(live.stats.lock().nvidia_driver_update(), None);

        note_nvidia_driver(live, "h264_nvenc", error, old_card);
        let shown = Some(NvidiaDriverUpdate::Unsupported);
        assert_eq!(live.stats.lock().nvidia_driver_update(), shown);
        let updated = || {
            vec![NvidiaAdapter {
                device_id: 0x1380,
                driver_version: Some(15 << 16 | 7000),
            }]
        };
        note_nvidia_driver(live.replaced(), "h264_nvenc", error, updated);
        assert_eq!(live.stats.lock().nvidia_driver_update(), shown);
    }

    /// Restart forgets the encoders that failed, as the driver may have been
    /// updated. An open that began before it and fails after it would keep
    /// the next pipeline from trying that encoder, with the old driver note.
    #[test]
    fn an_open_that_fails_after_a_restart_is_not_remembered() {
        let live = a_publisher();
        let size = (1920, 1080);
        let failures = parking_lot::Mutex::new(LaunchFailures::default());
        let fail = |publisher: Publisher, resets: u64, during: &dyn Fn()| {
            let error: Box<dyn std::error::Error + Send + Sync> = "refused".into();
            note_open_failure(
                publisher,
                (&failures, resets),
                "h264_amf",
                size,
                60,
                error.as_ref(),
                || {
                    during();
                    Some(vec![GpuVendor::Amd])
                },
            );
        };
        let nothing_kept = |when: &str| {
            assert!(failures.lock().opens.is_empty(), "{when}");
            assert!(failures.lock().vendors.is_empty(), "{when}");
            assert!(live.stats.lock().driver_update_vendors.is_empty(), "{when}");
        };
        fail(live.replaced(), 0, &|| {});
        nothing_kept("replaced before it failed");
        // Restart forgets while the cards are listed, before the old
        // pipeline is told to stop.
        fail(live, 0, &|| {
            let mut failures = failures.try_lock().expect("locked");
            *failures = LaunchFailures {
                resets: failures.resets + 1,
                ..Default::default()
            };
        });
        nothing_kept("forgotten while it failed");
        // The next pipeline's own failure counts.
        fail(live, 1, &|| {});
        assert!(failures.lock().earlier("h264_amf", size, 60).is_some());
        assert_eq!(live.stats.lock().driver_update_vendors, [GpuVendor::Amd]);
    }

    /// The pipeline ends, as a restart ends it, while the graphics cards are
    /// listed, which can hang in the driver. The next one doesn't repeat the
    /// open that failed, and the late driver note isn't put on its Stream
    /// page.
    #[test]
    fn a_failure_is_remembered_before_the_graphics_cards_are_listed() {
        let shared = SharedControl::new(0, 8_000_000);
        let publisher = Publisher::live(&shared);
        let size = (1920, 1080);
        let failures = parking_lot::Mutex::new(LaunchFailures::default());
        let error: Box<dyn std::error::Error + Send + Sync> = "refused".into();
        note_open_failure(
            publisher,
            (&failures, 0),
            "h264_amf",
            size,
            60,
            error.as_ref(),
            || {
                shared.running.store(false, Ordering::SeqCst);
                Some(vec![GpuVendor::Amd])
            },
        );
        assert!(failures.lock().earlier("h264_amf", size, 60).is_some());
        assert!(failures.lock().vendors.is_empty());
        assert!(publisher.stats.lock().driver_update_vendors.is_empty());
    }

    /// Every pipeline locks the remembered failures as it starts, and so
    /// does Restart. Listing the graphics cards can hang in the driver, and
    /// they with it.
    #[test]
    fn no_lock_is_held_while_the_graphics_cards_are_listed() {
        let publisher = a_publisher();
        let failures = parking_lot::Mutex::new(LaunchFailures::default());
        let error: Box<dyn std::error::Error + Send + Sync> = "refused".into();
        let mut listed = false;
        note_open_failure(
            publisher,
            (&failures, 0),
            "h264_amf",
            (1920, 1080),
            60,
            error.as_ref(),
            || {
                listed = true;
                assert!(failures.try_lock().is_some(), "the failures are locked");
                assert!(publisher.stats.try_lock().is_some(), "the stats are locked");
                Some(vec![GpuVendor::Amd])
            },
        );
        assert!(listed);
        assert_eq!(failures.lock().vendors, [GpuVendor::Amd]);
    }

    #[test]
    fn hevc_is_for_who_prefers_it_and_for_screens_too_large_for_h264() {
        for encoder in ["h264_nvenc", "h264_amf", "h264_qsv"] {
            for size in [(5120, 1440), (1440, 5120), (4098, 1440), (7680, 2160)] {
                assert!(too_large_for_h264(encoder, size), "{encoder} {size:?}");
            }
            // An odd last column isn't encoded.
            for size in [(3840, 2160), (4096, 4096), (4097, 1440)] {
                assert!(!too_large_for_h264(encoder, size), "{encoder} {size:?}");
            }
        }
        assert!(!too_large_for_h264("libx264", (5120, 1440)));
        assert!(!too_large_for_h264("hevc_nvenc", (5120, 1440)));

        for preferred in [false, true] {
            assert!(wants_hevc(true, preferred, Some(true)));
            assert!(!wants_hevc(true, preferred, Some(false)));
            assert!(wants_hevc(true, preferred, None));
            assert_eq!(wants_hevc(false, preferred, Some(true)), preferred);
            assert!(!wants_hevc(false, preferred, Some(false)));
            assert!(!wants_hevc(false, preferred, None));
        }
    }

    /// Mirror of a 5120-pixel screen, HEVC not chosen in Settings. An iPad
    /// gets it as HEVC from the card. A client that decodes only H.264 gets
    /// it from the processor. The card's H.264 encoder is never asked: it
    /// would fail, and the window would ask for a driver update.
    #[test]
    fn a_screen_too_large_for_h264_streams_as_hevc_from_the_card() {
        use eternal_wire::v2::control::{CAP_DECODE_H264, CAP_DECODE_HEVC};
        ffmpeg_next::init().unwrap();
        if ffmpeg_next::encoder::find_by_name("hevc_nvenc").is_none() {
            eprintln!("no hevc_nvenc in this FFmpeg build");
            return;
        }
        let connected = parking_lot::Mutex::new(None);
        let mut tried = Vec::new();
        let named = stream_size_until(
            || (5120, 64),
            GpuInfo {
                encoder_name: "h264_nvenc".to_string(),
                ..GpuInfo::software_fallback()
            },
            |shared| {
                crate::transport::test_client(shared, CAP_DECODE_H264 | CAP_DECODE_HEVC);
                *connected.lock() = Some(shared.clone());
            },
            |name| {
                tried.push(name.to_string());
                None
            },
            |encoder| {
                if encoder == "hevc_nvenc" {
                    if let Some(shared) = connected.lock().take() {
                        crate::transport::test_client(&shared, CAP_DECODE_H264);
                    }
                }
                encoder == "libx264"
            },
        );
        assert_eq!(
            named,
            [
                ("hevc_nvenc".to_string(), false),
                ("libx264".to_string(), false)
            ]
        );
        assert_eq!(tried, ["hevc_nvenc", "libx264"]);
    }

    fn nvenc_card() -> GpuInfo {
        GpuInfo {
            encoder_name: "h264_nvenc".to_string(),
            ..GpuInfo::software_fallback()
        }
    }

    fn no_hevc_nvenc() -> bool {
        ffmpeg_next::init().unwrap();
        let missing = ffmpeg_next::encoder::find_by_name("hevc_nvenc").is_none();
        if missing {
            // The app's own FFmpeg has it, with or without such a card.
            if cfg!(windows) {
                panic!("no hevc_nvenc in this FFmpeg build");
            }
            eprintln!("no hevc_nvenc in this FFmpeg build");
        }
        missing
    }

    /// The iPad doesn't show the HEVC picture of a large screen (see
    /// `transport::large_hevc`): the processor encodes it as H.264, which is
    /// no fallback to report.
    #[test]
    fn an_ipad_that_shows_no_large_hevc_gets_h264_from_the_processor() {
        if no_hevc_nvenc() {
            return;
        }
        let connected = parking_lot::Mutex::new(None);
        let mut tried = Vec::new();
        let named = stream_size_until(
            || (5120, 64),
            nvenc_card(),
            |shared| {
                crate::transport::test_hevc_session(shared);
                *connected.lock() = Some(shared.clone());
            },
            |name| {
                tried.push(name.to_string());
                None
            },
            |encoder| {
                if encoder == "hevc_nvenc" {
                    if let Some(shared) = connected.lock().take() {
                        let mut session = shared.session.lock();
                        let id = session.session_id().unwrap();
                        let now = Instant::now();
                        session.note_keyframe_sent(id, (1, 0), Some((5120, 64)), now);
                        session.hevc_chosen(false);
                        assert!(session.large_hevc_refused((5120, 64)));
                    }
                }
                encoder == "libx264"
            },
        );
        assert_eq!(
            named,
            [
                ("hevc_nvenc".to_string(), false),
                ("libx264".to_string(), false)
            ]
        );
        assert_eq!(tried, ["hevc_nvenc", "libx264"]);
    }

    /// The whole way back, through the real transport: the frames say that
    /// they are HEVC of a large screen, an iPad reports them and shows no
    /// picture, and the processor takes over on the same connection. Only
    /// the card is a stand-in.
    #[test]
    fn an_ipad_that_reports_no_large_hevc_gets_h264_from_the_processor() {
        use eternal_wire::v2::control::{
            encode_control, parse_control, ControlMessage, Hello2, KeyframeReason, KeyframeRequest,
            ReceiverReport, CAP_DECODE_H264, CAP_DECODE_HEVC,
        };
        use eternal_wire::v2::media::MediaHeader;
        use std::time::Duration;
        if no_hevc_nvenc() {
            return;
        }
        // The transport's session starts through `act`, which uses it.
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        let ipad = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        ipad.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|socket| socket.local_addr())
            .unwrap()
            .port();
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: 0,
            decoder_caps: CAP_DECODE_H264 | CAP_DECODE_HEVC,
            feature_caps: 0,
            screen_px_w: 2388,
            screen_px_h: 1668,
            screen_pt_w: 1194,
            screen_pt_h: 834,
            refresh_hz: 60,
            device_name: "no large HEVC".into(),
            device_id: 1,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let mut sessions = std::collections::BTreeSet::new();
        // Whether HEVC is refused at the size, and at a smaller large one.
        let mut refused = (false, false);
        let deliver = |nals: mpsc::Receiver<NALUnit>, shared: &SharedControl| {
            let transport = {
                let shared = shared.clone();
                std::thread::spawn(move || {
                    let (_audio_tx, audio_rx) = mpsc::channel(4);
                    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap()
                        .block_on(crate::transport::start_sender(
                            nals,
                            audio_rx,
                            port,
                            shared,
                            supervisor_tx,
                            1,
                        ))
                        .map_err(|error| error.to_string())
                        .unwrap();
                })
            };
            let mut id = 0;
            let mut msg_seq = 0;
            let mut report = ReceiverReport::default();
            let mut spoke = Instant::now() - Duration::from_secs(1);
            let mut bytes = [0u8; 2048];
            while shared.running.load(Ordering::SeqCst) {
                if spoke.elapsed() >= Duration::from_millis(200) {
                    spoke = Instant::now();
                    let mut say = |message: &ControlMessage| {
                        msg_seq += 1;
                        // The transport may not listen yet.
                        let _ = ipad
                            .send_to(&encode_control(id, msg_seq, message), ("127.0.0.1", port));
                    };
                    if id == 0 {
                        say(&hello);
                    } else {
                        say(&ControlMessage::ReceiverReport(report));
                        say(&ControlMessage::KeyframeRequest(KeyframeRequest {
                            stream_epoch: report.stream_epoch,
                            last_complete_seq: 0,
                            reason: KeyframeReason::DecodeError,
                            max_media_dgram: 0,
                        }));
                    }
                }
                let Ok(len) = ipad.recv(&mut bytes) else {
                    continue;
                };
                if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&bytes[..len]) {
                    id = ack.session_id;
                } else if let Ok((header, _)) = MediaHeader::decode(&bytes[..len]) {
                    sessions.insert(header.session_id);
                    report.stream_epoch = header.stream_epoch;
                    report.highest_seq = header.frame_seq;
                    report.frames_complete += u32::from(header.frag_index + 1 == header.frag_count);
                }
            }
            let session = shared.session.lock();
            refused = (
                session.large_hevc_refused((5120, 64)),
                session.large_hevc_refused((5120, 62)),
            );
            drop(session);
            transport.join().unwrap();
        };
        let mut tried = Vec::new();
        let named = stream_to(
            deliver,
            || (5120, 64),
            nvenc_card(),
            |shared| shared.pairing.lock().required = false,
            |name| {
                tried.push(name.to_string());
                None
            },
            |encoder| encoder == "libx264",
        );
        assert_eq!(
            named,
            [
                ("hevc_nvenc".to_string(), false),
                ("libx264".to_string(), false)
            ]
        );
        assert_eq!(tried, ["hevc_nvenc", "libx264"]);
        assert_eq!(sessions.len(), 1, "it had to connect again");
        assert_eq!(refused, (true, false));
    }

    /// The card refuses a tall screen as HEVC, or its driver doesn't answer.
    /// The processor encodes the very frame it was opened for, as a still
    /// desktop has no other for a while. The card's H.264 encoder isn't
    /// asked.
    #[test]
    fn a_large_screen_the_card_refuses_as_hevc_goes_to_the_processor() {
        if no_hevc_nvenc() {
            return;
        }
        for stalls in [false, true] {
            let mut tried = Vec::new();
            let mut asked = 0;
            let named = stream_size_until(
                || (64, 5120),
                nvenc_card(),
                crate::transport::test_hevc_session,
                |name| {
                    tried.push(name.to_string());
                    (name == "hevc_nvenc").then(|| {
                        if stalls {
                            Err(Box::new(OpenStalled("open timed out".into())) as _)
                        } else {
                            Err("refused".into())
                        }
                    })
                },
                |encoder| {
                    // Called before each frame: only one is published until
                    // the processor has it.
                    asked += 1;
                    let until = Instant::now() + std::time::Duration::from_secs(10);
                    while asked == 2 && Instant::now() < until {
                        if PIPELINE_STATS.lock().active_encoder == "libx264" {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    encoder == "libx264" || asked == 3
                },
            );
            assert_eq!(named, [("libx264".to_string(), false)], "stalls: {stalls}");
            assert_eq!(tried, ["hevc_nvenc", "libx264"], "stalls: {stalls}");
        }
    }

    /// A monitor turns while it streams: the card refuses it tall and takes
    /// it wide. The stream goes on without a pipeline restart both times.
    #[test]
    fn a_large_screen_that_turns_goes_to_the_processor_and_back() {
        if no_hevc_nvenc() {
            return;
        }
        let size = parking_lot::Mutex::new((5120, 64));
        let mut tried = Vec::new();
        let mut turned = false;
        let named = stream_size_until(
            || *size.lock(),
            nvenc_card(),
            crate::transport::test_hevc_session,
            |name| {
                tried.push(name.to_string());
                let tall = *size.lock() == (64, 5120);
                (name == "hevc_nvenc" && tall).then(|| Err("refused".into()))
            },
            |encoder| match encoder {
                "hevc_nvenc" if turned => true,
                "hevc_nvenc" => {
                    *size.lock() = (64, 5120);
                    false
                }
                "libx264" => {
                    turned = true;
                    *size.lock() = (5120, 64);
                    false
                }
                _ => false,
            },
        );
        assert_eq!(
            named,
            [
                ("hevc_nvenc".to_string(), false),
                ("libx264".to_string(), false),
                ("hevc_nvenc".to_string(), false)
            ]
        );
        // The tall size was refused both with the previous session
        // held and with its slot free. Turning back still takes one open.
        assert_eq!(
            tried,
            [
                "hevc_nvenc",
                "hevc_nvenc",
                "hevc_nvenc",
                "libx264",
                "hevc_nvenc"
            ]
        );
    }

    /// A very wide screen on the processor says nothing about the second
    /// screen, which the card encodes: it still gets the iPad's own pixels.
    #[test]
    fn a_large_screen_on_the_processor_keeps_the_second_screens_sharp_text() {
        let publisher = a_publisher();
        let sharp = &publisher.shared.sharp_text;
        sharp.turn_on();
        sharp.encoder_chosen("h264_amf");
        for (on_processor, fits) in [(Some(OnProcessor::ForTheSize), true), (None, false)] {
            assert!(note_encoder_opened(
                publisher,
                "libx264",
                60,
                &nvenc_card(),
                on_processor
            ));
            assert!(!publisher.stats.lock().using_software_fallback);
            assert_eq!(sharp.fits((2732, 2048), 60, Instant::now()), fits);
        }
    }

    /// The card refuses a screen like this whatever its driver, so the
    /// window doesn't ask for a driver update. The size is remembered.
    #[test]
    fn a_refused_large_screen_asks_for_no_driver_update() {
        let publisher = a_publisher();
        let failures = parking_lot::Mutex::new(LaunchFailures::default());
        let error: Box<dyn std::error::Error + Send + Sync> = "refused".into();
        for (size, noted) in [((1440, 5120), false), ((1920, 1080), true)] {
            note_open_failure(
                publisher,
                (&failures, 0),
                "hevc_amf",
                size,
                60,
                error.as_ref(),
                || Some(vec![GpuVendor::Amd]),
            );
            assert!(failures.lock().earlier("hevc_amf", size, 60).is_some());
            assert_eq!(!failures.lock().vendors.is_empty(), noted, "{size:?}");
        }
        assert_eq!(
            publisher.stats.lock().driver_update_vendors,
            [GpuVendor::Amd]
        );
    }

    /// The encode loop, streaming 64x64 from encoders that `open` names a
    /// result for or that open as libx264, until `done` with the encoder the
    /// stats name. Returns each encoder they named, and whether as a
    /// software fallback.
    fn stream_until(
        gpu: GpuInfo,
        client_hevc: bool,
        open: impl FnMut(&str) -> Option<OpenSessionResult> + Send,
        done: impl FnMut(&str) -> bool,
    ) -> Vec<(String, bool)> {
        let connect = |shared: &SharedControl| {
            shared.hevc_enabled.store(client_hevc, Ordering::SeqCst);
            if client_hevc {
                crate::transport::test_hevc_session(shared);
            }
        };
        stream_size_until(|| (64, 64), gpu, connect, open, done)
    }

    /// [`stream_until`] at each frame's `size`, with the client `connect`
    /// brings.
    fn stream_size_until(
        size: impl Fn() -> (u32, u32),
        gpu: GpuInfo,
        connect: impl FnOnce(&SharedControl),
        open: impl FnMut(&str) -> Option<OpenSessionResult> + Send,
        done: impl FnMut(&str) -> bool,
    ) -> Vec<(String, bool)> {
        let deliver = |mut nals: mpsc::Receiver<NALUnit>, _: &SharedControl| {
            while nals.blocking_recv().is_some() {}
        };
        stream_to(deliver, size, gpu, connect, open, done)
    }

    /// [`stream_size_until`] with what is encoded given to `deliver`, on a
    /// thread of its own, until the stream stops running.
    fn stream_to(
        deliver: impl FnOnce(mpsc::Receiver<NALUnit>, &SharedControl) + Send,
        size: impl Fn() -> (u32, u32),
        gpu: GpuInfo,
        connect: impl FnOnce(&SharedControl),
        mut open: impl FnMut(&str) -> Option<OpenSessionResult> + Send,
        mut done: impl FnMut(&str) -> bool,
    ) -> Vec<(String, bool)> {
        use std::time::Duration;
        let _alone = crate::supervisor::ENCODE_LOOP_TEST.lock();
        // Restoring the stats at the end restores the audio's too.
        let _audio = crate::audio::STATS_TEST_LOCK.lock();
        let shared = SharedControl::new(0, 8_000_000);
        shared.running.store(true, Ordering::SeqCst);
        connect(&shared);
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let stats = &*PIPELINE_STATS;
        let previous = stats.lock().clone();
        stats.lock().mark_pipeline_started();
        let (producer, consumer) = crate::capture::frame_slot();
        let (tx, rx) = mpsc::channel(NAL_CHANNEL_CAPACITY);
        let mut named: Vec<(String, bool)> = Vec::new();
        let stream = shared.clone();
        std::thread::scope(|scope| {
            scope.spawn(|| deliver(rx, &stream));
            let stage = scope.spawn(move || {
                run_encode_loop(
                    consumer,
                    tx,
                    shared,
                    gpu,
                    generation,
                    |name, width, height, bitrate, fps, _, how, progress| {
                        if let Some(result) = open(name) {
                            return result;
                        }
                        let mut state = EncoderState::new(
                            a_publisher(),
                            "libx264",
                            width,
                            height,
                            bitrate,
                            fps,
                            &mut EncoderInput::Yuv420,
                            how,
                            progress,
                        )?;
                        state.opened_encoder = name.to_string();
                        Ok(state)
                    },
                )
                .map_err(|error| error.to_string())
            });
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut frame_number = 0;
            while !stage.is_finished() && Instant::now() < deadline {
                let now = {
                    let stats = stats.lock();
                    (stats.active_encoder.clone(), stats.using_software_fallback)
                };
                if !now.0.is_empty() && named.last() != Some(&now) {
                    named.push(now.clone());
                }
                if done(&now.0) {
                    break;
                }
                frame_number += 1;
                let (width, height) = size();
                producer.publish(RawFrame {
                    frame_number,
                    timestamp: Instant::now(),
                    data: std::sync::Arc::new(crate::capture::frame_buffer(
                        (width * height * 4) as usize,
                    )),
                    width,
                    height,
                    cached: false,
                    #[cfg(target_os = "macos")]
                    surface: None,
                });
                std::thread::sleep(Duration::from_millis(5));
            }
            producer.close();
            let stopped = stage.join().unwrap();
            stream.running.store(false, Ordering::SeqCst);
            assert_eq!(stopped, Ok(()));
        });
        *stats.lock() = previous;
        named
    }

    /// A card with no free session refuses the overlap at a new size. The
    /// next open gets the place that was freed, with the input it had.
    #[test]
    fn a_full_card_keeps_its_input_after_a_resize() {
        if ffmpeg_next::init().is_err()
            || ffmpeg_next::encoder::find_by_name("h264_nvenc").is_none()
        {
            return;
        }
        let _alone = crate::supervisor::ENCODE_LOOP_TEST.lock();
        let _audio = crate::audio::STATS_TEST_LOCK.lock();
        let previous = PIPELINE_STATS.lock().clone();
        let shared = SharedControl::new(0, 8_000_000);
        shared.running.store(true, Ordering::SeqCst);
        *shared.encoder_override.lock() = Some("h264_nvenc".into());
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        PIPELINE_STATS.lock().mark_pipeline_started();
        let (source, frames) = crate::capture::frame_slot();
        let (sender, mut nals) = mpsc::channel(16);
        let picture = |number, width: u32| RawFrame {
            timestamp: Instant::now(),
            frame_number: number,
            data: std::sync::Arc::new(crate::capture::frame_buffer((width * 96 * 4) as usize)),
            width,
            height: 96,
            cached: false,
            #[cfg(target_os = "macos")]
            surface: None,
        };
        source.publish(picture(1, 128));
        let mut opens = Vec::new();
        let result = run_encode_loop(
            frames,
            sender,
            shared,
            GpuInfo::software_fallback(),
            generation,
            |_, width, height, bitrate, fps, input, how, progress| {
                opens.push((width, *input));
                if matches!(how, Opening::Replacing(_)) {
                    *input = EncoderInput::Yuv420;
                    return Err("no free session".into());
                }
                let mut state = EncoderState::new(
                    a_publisher(),
                    "libx264",
                    width,
                    height,
                    bitrate,
                    fps,
                    &mut EncoderInput::Yuv420,
                    Opening::First,
                    progress,
                )?;
                state.opened_encoder = "h264_nvenc".into();
                if width == 128 {
                    source.publish(picture(2, 160));
                }
                source.close();
                Ok(state)
            },
        );
        *PIPELINE_STATS.lock() = previous;
        result.unwrap();
        assert_eq!(
            opens,
            [
                (128, EncoderInput::Automatic),
                (160, EncoderInput::Automatic),
                (160, EncoderInput::Automatic)
            ]
        );
        let mut sent = Vec::new();
        while let Some(nal) = nals.blocking_recv() {
            sent.push((nal.sequence, nal.is_keyframe));
        }
        assert_eq!(sent, [(1, true), (2, true)]);
    }

    /// A driver can refuse the new size while the old stream is still open.
    /// The new picture must go out without restarting capture or transport.
    #[test]
    fn a_refused_resize_keeps_the_stream_on_the_processor() {
        ffmpeg_next::init().unwrap();
        let resized = std::sync::atomic::AtomicBool::new(false);
        let mut opened = false;
        let mut refused = false;
        let gpu = GpuInfo {
            encoder_name: "mpeg4".to_string(),
            ..GpuInfo::software_fallback()
        };
        let mut pictures = Vec::new();
        let named = stream_to(
            |mut nals, _| {
                while let Some(nal) = nals.blocking_recv() {
                    if nal.is_keyframe {
                        let codec =
                            ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap();
                        let mut decoder = ffmpeg_next::codec::Context::new_with_codec(codec)
                            .decoder()
                            .video()
                            .unwrap();
                        decoder
                            .send_packet(&ffmpeg_next::Packet::copy(&nal.data))
                            .unwrap();
                        let mut picture = ffmpeg_next::frame::Video::empty();
                        decoder.receive_frame(&mut picture).unwrap();
                        pictures.push((picture.width(), picture.height()));
                    }
                }
            },
            || {
                if resized.load(Ordering::SeqCst) {
                    (96, 64)
                } else {
                    (64, 64)
                }
            },
            gpu,
            |_| {},
            |name| {
                if name == "mpeg4" && std::mem::replace(&mut opened, true) {
                    refused = true;
                    return Some(Err("size refused".into()));
                }
                None
            },
            |encoder| {
                if encoder == "mpeg4" {
                    resized.store(true, Ordering::SeqCst);
                }
                encoder == "libx264"
            },
        );
        assert!(refused);
        assert_eq!(pictures.first(), Some(&(64, 64)));
        assert_eq!(pictures.last(), Some(&(96, 64)));
        assert_eq!(
            named,
            [("mpeg4".to_string(), false), ("libx264".to_string(), true)]
        );
    }

    /// An open card session stops accepting frames. An encoder drained
    /// before its first picture gives send_frame a real FFmpeg error.
    #[test]
    fn a_failed_card_session_keeps_streaming_from_the_processor() {
        ffmpeg_next::init().unwrap();
        let mut tried = Vec::new();
        let mut keyframe = false;
        stream_to(
            |mut nals, _| {
                while let Some(nal) = nals.blocking_recv() {
                    keyframe |= nal.is_keyframe;
                }
            },
            || (64, 64),
            GpuInfo {
                encoder_name: "mpeg4".to_string(),
                ..GpuInfo::software_fallback()
            },
            |_| {},
            |name| {
                tried.push(name.to_string());
                if name == "libx264" {
                    return None;
                }
                let mut state = EncoderState::new(
                    a_publisher(),
                    "libx264",
                    64,
                    64,
                    8_000_000,
                    60,
                    &mut EncoderInput::Yuv420,
                    Opening::First,
                    &mut || {},
                )
                .unwrap();
                state.opened_encoder = "h264_amf".into();
                state.encoder.send_eof().unwrap();
                Some(Ok(state))
            },
            |encoder| encoder == "libx264",
        );
        assert_eq!(tried, ["mpeg4", "libx264"]);
        assert!(keyframe);
    }

    /// H.265 takes long to open, so the processor streams meanwhile, and
    /// then the card refuses it. H.264 on the card opens next: the window
    /// and the iPad no longer say the processor stands in for the card.
    #[test]
    fn hardware_h264_after_a_refused_background_hevc_open_is_no_fallback() {
        use ffmpeg_next::format::Pixel;
        ffmpeg_next::init().unwrap();
        let Some((h264, hevc)) = [
            ("h264_nvenc", "hevc_nvenc"),
            ("h264_videotoolbox", "hevc_videotoolbox"),
        ]
        .into_iter()
        .find(|(h264, hevc)| {
            ffmpeg_next::encoder::find_by_name(h264).is_some()
                && ffmpeg_next::encoder::find_by_name(hevc).is_some()
        }) else {
            eprintln!("no hardware encoder in this FFmpeg build");
            return;
        };
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let refuse = parking_lot::Mutex::new(None);
        let named = stream_until(
            GpuInfo {
                encoder_name: h264.to_string(),
                ..GpuInfo::software_fallback()
            },
            true,
            |name| {
                (name == hevc).then(|| {
                    let (release, open) =
                        parked_background_open(lanes, name, Pixel::YUV420P, || {
                            Err(ffmpeg_next::Error::Other {
                                errno: libc::EINVAL,
                            })
                        });
                    *refuse.lock() = Some(release);
                    Err(still_opening(name, open))
                })
            },
            |encoder| {
                if encoder == "libx264" {
                    // Dropping it lets the open return.
                    refuse.lock().take();
                }
                encoder == h264
            },
        );
        assert_eq!(
            named,
            [("libx264".to_string(), true), (h264.to_string(), false)]
        );
    }

    /// Startup's GPU detection did not answer, so the processor encodes for
    /// a card. H.264 on the processor, while H.265 on it takes long to open,
    /// is still that fallback.
    #[test]
    fn libx264_while_libx265_opens_after_a_stalled_detection_is_a_fallback() {
        use ffmpeg_next::format::Pixel;
        ffmpeg_next::init().unwrap();
        if ffmpeg_next::encoder::find_by_name("libx265").is_none() {
            eprintln!("no libx265 in this FFmpeg build");
            return;
        }
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let mut held = Vec::new();
        let named = stream_until(
            GpuInfo {
                detection_stalled: true,
                ..GpuInfo::software_fallback()
            },
            true,
            |name| {
                (name == "libx265").then(|| {
                    let (release, open) =
                        parked_background_open(lanes, name, Pixel::YUV420P, real_yuv_encoder);
                    held.push(release);
                    Err(still_opening(name, open))
                })
            },
            |encoder| encoder == "libx264",
        );
        assert_eq!(named, [("libx264".to_string(), true)]);
    }

    /// Stop came while the driver took its time to refuse a reopen, and the
    /// encoder still open holds its frames, as NVENC does, so nothing it
    /// gives back ends the loop.
    #[test]
    fn an_encode_loop_stopped_during_a_refused_reopen_ends() {
        ffmpeg_next::init().unwrap();
        let mut opens = 0;
        let mut frames_since_stop = 0;
        let stopped = std::sync::atomic::AtomicBool::new(false);
        stream_until(
            GpuInfo::software_fallback(),
            false,
            |name| {
                opens += 1;
                if opens > 1 {
                    PIPELINE_STATS.lock().mark_pipeline_stopped();
                    stopped.store(true, Ordering::SeqCst);
                    return Some(Err(format!("{name} open failed").into()));
                }
                let mut state = EncoderState::new(
                    a_publisher(),
                    name,
                    64,
                    64,
                    8_000_000,
                    60,
                    &mut EncoderInput::Yuv420,
                    Opening::First,
                    &mut || {},
                )
                .unwrap();
                let mut options = ffmpeg_next::Dictionary::new();
                options.set("x264-params", "rc-lookahead=250:keyint=500");
                state.encoder = yuv_encoder(options).unwrap();
                // So that the next frame reopens it.
                state.opened_fps = 1;
                Some(Ok(state))
            },
            |_| {
                frames_since_stop += u32::from(stopped.load(Ordering::SeqCst));
                frames_since_stop > 200
            },
        );
        assert!(stopped.load(Ordering::SeqCst), "never reopened");
        assert!(frames_since_stop <= 200, "still encoding");
    }

    /// An override FFmpeg lacks (VideoToolbox on Windows) starts the
    /// pipeline on detection's encoder as Automatic, which the NVIDIA driver
    /// notice treats as such.
    #[test]
    fn an_unavailable_encoder_override_starts_on_the_detected_encoder() {
        let gpu = GpuInfo {
            encoder_name: "h264_nvenc".to_string(),
            codec_display_name: "H.264 (NVENC)".to_string(),
            ..GpuInfo::software_fallback()
        };
        let windows = |name: &str| name != "h264_videotoolbox";
        let applied = |name: Option<&str>| {
            let (name, _, overridden) = applied_encoder(name.map(Into::into), &gpu, windows);
            (name, overridden)
        };
        assert_eq!(
            applied(Some("h264_videotoolbox")),
            ("h264_nvenc".into(), false)
        );
        assert_eq!(applied(None), ("h264_nvenc".into(), false));
        assert_eq!(applied(Some("h264_qsv")), ("h264_qsv".into(), true));
    }

    #[test]
    fn a_failed_automatic_bgra_open_falls_back_to_yuv420_and_stays_there() {
        use ffmpeg_next::format::Pixel;
        let nvenc = [Pixel::YUV420P, Pixel::NV12, Pixel::BGRZ, Pixel::BGRA];
        type Opened = Result<Pixel, Box<dyn std::error::Error + Send + Sync>>;
        let refuse_bgra = |tried: &mut Vec<Pixel>, format: Pixel| -> Opened {
            tried.push(format);
            if format == Pixel::BGRA {
                Err("h264_nvenc open failed: FFmpeg code=-22".into())
            } else {
                Ok(format)
            }
        };

        let mut input = EncoderInput::Automatic;
        let mut tried = Vec::new();
        let opened = open_at_input(&mut input, "h264_nvenc", &nvenc, |format| {
            refuse_bgra(&mut tried, format)
        });
        assert_eq!(opened.unwrap(), Pixel::YUV420P);
        assert_eq!(tried, [Pixel::BGRA, Pixel::YUV420P]);
        assert_eq!(input, EncoderInput::Yuv420);
        // A reopen (bitrate, HEVC) goes straight to YUV420P.
        tried.clear();
        let opened = open_at_input(&mut input, "hevc_nvenc", &nvenc, |format| {
            refuse_bgra(&mut tried, format)
        });
        assert_eq!(opened.unwrap(), Pixel::YUV420P);
        assert_eq!(tried, [Pixel::YUV420P]);

        // A BGRA that opens stays.
        let mut input = EncoderInput::Automatic;
        let opened = open_at_input(&mut input, "h264_nvenc", &nvenc, Ok);
        assert_eq!(opened.unwrap(), Pixel::BGRA);
        assert_eq!(input, EncoderInput::Automatic);

        // A picked BGRA fails as before: the next encoder is tried instead.
        let mut input = EncoderInput::Bgra;
        tried.clear();
        assert!(open_at_input(&mut input, "h264_nvenc", &nvenc, |format| {
            refuse_bgra(&mut tried, format)
        })
        .is_err());
        assert_eq!(tried, [Pixel::BGRA]);
        assert_eq!(input, EncoderInput::Bgra);

        // A stall says nothing about BGRA, and holds FFmpeg's lock.
        let mut input = EncoderInput::Automatic;
        let mut tries = 0;
        let stalled = open_at_input(&mut input, "h264_nvenc", &nvenc, |_| -> Opened {
            tries += 1;
            Err(Box::new(OpenStalled(
                "h264_nvenc open failed: stalled".into(),
            )))
        });
        assert!(is_open_stall(stalled.unwrap_err().as_ref()));
        assert_eq!(tries, 1);
        assert_eq!(input, EncoderInput::Automatic);

        // Other encoders never had BGRA, so their failure is theirs.
        let mut input = EncoderInput::Automatic;
        let mut tried = Vec::new();
        assert!(open_at_input(
            &mut input,
            "h264_amf",
            &[Pixel::NV12, Pixel::YUV420P],
            |format| -> Opened {
                tried.push(format);
                Err("h264_amf open failed".into())
            }
        )
        .is_err());
        assert_eq!(tried, [Pixel::YUV420P]);
        assert_eq!(input, EncoderInput::Automatic);
    }

    /// ETERNAL_ENCODER=hevc_nvenc streams HEVC: its label says so, and HEVC
    /// stays on it instead of looking for an H.265 sibling it doesn't have.
    #[test]
    fn an_hevc_override_is_labelled_and_streamed_as_hevc() {
        for (name, label) in [
            ("hevc_nvenc", "HEVC (NVENC)"),
            ("hevc_amf", "HEVC (AMF)"),
            ("hevc_qsv", "HEVC (QSV)"),
            ("libx265", "HEVC (x265)"),
        ] {
            assert_eq!(codec_display_name_for(name), label);
            assert_eq!(hevc_encoder_for(name), Some(name));
        }
        for name in ["h264_nvenc", "h264_amf", "h264_qsv", "libx264"] {
            assert!(codec_display_name_for(name).starts_with("H.264 ("));
            assert_eq!(hevc_encoder_for(name), hevc_variant_of(name));
        }
        // Still unknown, so still warned about.
        assert_eq!(codec_display_name_for("mystery_codec"), "mystery_codec");
        assert_eq!(hevc_encoder_for("mystery_codec"), None);
    }

    #[test]
    fn amf_keyframe_requests_reopen_the_session_at_most_twice_a_second() {
        let long_ago = Some(std::time::Duration::from_secs(5));
        let just_now = Some(std::time::Duration::from_millis(100));
        for name in ["h264_amf", "hevc_amf"] {
            assert!(reopen_for_keyframe(name, 1, None), "{name}");
            assert!(reopen_for_keyframe(name, 300, long_ago), "{name}");
            // A fresh session's first frame is already an IDR.
            assert!(!reopen_for_keyframe(name, 0, None), "{name}");
            assert!(!reopen_for_keyframe(name, 300, just_now), "{name}");
        }
        // These encoders turn AVFrame::pict_type into a keyframe themselves.
        for name in ["h264_nvenc", "hevc_nvenc", "h264_qsv", "libx264", "libx265"] {
            assert!(!reopen_for_keyframe(name, 300, None), "{name}");
        }
    }

    #[test]
    fn a_resume_keyframe_request_reopens_only_amf_and_only_after_its_cooldown() {
        // The encode loop's keyframe calls, one frame every 16 ms. The session
        // grants the iPad's requests (Resume among them) at most every 500 ms
        // and sets `force_next_idr` for each; the loop reopens AMF for one at
        // most every 500 ms and forces an IDR on the others' open session.
        let grants = [0, 500, 1_000, 1_600];
        for name in ["h264_amf", "hevc_amf", "h264_nvenc", "h264_qsv", "libx264"] {
            let mut pending = false;
            let mut frames_submitted = 300;
            let mut last_keyframe_reopen: Option<u64> = None;
            let (mut reopens, mut idrs) = (Vec::new(), 0);
            for now in (0..3_000).step_by(16) {
                pending |= grants.iter().any(|&at| (now..now + 16).contains(&at));
                let since = last_keyframe_reopen.map(|at| Duration::from_millis(now - at));
                if pending && reopen_for_keyframe(name, frames_submitted, since) {
                    last_keyframe_reopen = Some(now);
                    frames_submitted = 0;
                    reopens.push(now);
                }
                if take_keyframe_request(&mut pending, name, frames_submitted) {
                    idrs += 1;
                }
                frames_submitted += 1;
            }
            assert_eq!(idrs, grants.len(), "{name}: one IDR per grant");
            if ignores_forced_keyframes(name) {
                assert_eq!(reopens, [0, 512, 1_024, 1_600], "{name}: 500 ms apart");
            } else {
                assert!(reopens.is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn amf_keeps_keyframe_requests_pending_until_a_fresh_session() {
        for name in ["h264_amf", "hevc_amf"] {
            let mut pending = true;
            for millis in [0, 100, 499] {
                assert!(!reopen_for_keyframe(
                    name,
                    10,
                    Some(std::time::Duration::from_millis(millis))
                ));
                assert!(!take_keyframe_request(&mut pending, name, 10));
                assert!(pending, "{name} lost the deferred request");
            }
            assert!(reopen_for_keyframe(
                name,
                10,
                Some(std::time::Duration::from_millis(500))
            ));
            // A failed reopen leaves the old session in place.
            assert!(!take_keyframe_request(&mut pending, name, 10));
            assert!(pending);
            // A successful reopen starts its frame counter at zero.
            assert!(take_keyframe_request(&mut pending, name, 0));
            assert!(!pending);
            assert!(!take_keyframe_request(&mut pending, name, 0));
        }
        let mut pending = true;
        assert!(take_keyframe_request(&mut pending, "libx264", 10));
        assert!(!pending);
    }

    fn raw(frame_number: u64, data: &std::sync::Arc<Vec<u8>>) -> RawFrame {
        RawFrame {
            frame_number,
            timestamp: Instant::now(),
            data: std::sync::Arc::clone(data),
            width: 2,
            height: 2,
            cached: false,
            #[cfg(target_os = "macos")]
            surface: None,
        }
    }

    /// A picture given again to bring out a keyframe keeps its capture time
    /// and number, but is a separate frame to the encoder: it must not share
    /// the PTS of the frame before it, under ETERNAL_LEGACY_PTS too.
    #[test]
    fn a_picture_given_again_gets_its_own_pts_in_both_pts_modes() {
        ffmpeg_next::init().unwrap();
        for legacy in [false, true] {
            let mut state = libx264_at(640, 360);
            state.legacy_pts = legacy;
            let captured = Instant::now();
            // Frame 7, given again twice, then capture's next frame.
            let frames = [(captured, 7), (captured, 7), (captured, 7)]
                .into_iter()
                .chain([(captured + Duration::from_millis(16), 8)]);
            let mut pts = Vec::new();
            for (at, n) in frames {
                let next = state.next_pts(at, n);
                state.frame.set_pts(Some(next));
                state.send_frame(next, at, n).unwrap();
                while state.encoder.receive_packet(&mut state.packet).is_ok() {}
                pts.push(next);
            }
            assert!(
                pts.windows(2).all(|pair| pair[0] < pair[1]),
                "legacy={legacy}: PTS {pts:?}"
            );
        }
    }

    /// Capture recycles three buffers, and the mailbox may hold one while the
    /// encoder works on another. A kept picture that outlived a newer capture
    /// took the third: the synthetic source found no free buffer and panicked.
    #[test]
    fn a_newer_capture_releases_the_kept_picture_before_it_is_encoded() {
        let (producer, consumer) = crate::capture::frame_slot();
        let kept = std::sync::Arc::new(vec![0u8; 16]);
        let newer = std::sync::Arc::new(vec![0u8; 16]);
        let mut owed = OwedKeyframe::until(Instant::now() + Duration::from_secs(5));
        owed.picture = Some(raw(1, &kept));
        producer.publish(raw(2, &newer));
        let Next::Frame(frame) = owed.next(&consumer) else {
            panic!("no frame");
        };
        assert_eq!(frame.frame_number, 2);
        assert_eq!(
            std::sync::Arc::strong_count(&kept),
            1,
            "the kept picture still pins a capture buffer while the newer one is encoded"
        );
    }

    #[test]
    fn the_deadline_counts_from_the_first_keyframe_submission() {
        let kept = std::sync::Arc::new(vec![0u8; 16]);
        let submitted = Instant::now()
            .checked_sub(Duration::from_millis(200))
            .unwrap();
        // The keyframe went in 200 ms ago; sending and receiving took that long.
        let owed = OwedKeyframe::after_encode(
            None,
            Some(raw(1, &kept)),
            false,
            submitted,
            KEYFRAME_FLUSH_WAIT,
        )
        .expect("the keyframe is owed");
        assert_eq!(owed.until, submitted + KEYFRAME_FLUSH_FOR);
        // A retry submitted later keeps the first deadline.
        let owed = OwedKeyframe::after_encode(
            Some(owed),
            Some(raw(1, &kept)),
            false,
            Instant::now(),
            KEYFRAME_FLUSH_WAIT,
        )
        .expect("still owed");
        assert_eq!(owed.until, submitted + KEYFRAME_FLUSH_FOR);
        assert!(
            OwedKeyframe::after_encode(
                Some(owed),
                Some(raw(1, &kept)),
                true,
                Instant::now(),
                KEYFRAME_FLUSH_WAIT
            )
            .is_none(),
            "the keyframe came out"
        );
        assert!(
            OwedKeyframe::after_encode(None, None, false, submitted, KEYFRAME_FLUSH_WAIT).is_none()
        );
    }

    const ENCODE: Duration = Duration::from_millis(2);

    /// Replays capture on a fake clock through the rule the encode loop
    /// uses, as if a keyframe were owed after every picture: encoding ends
    /// [`ENCODE`] after a picture is captured, and the picture is given
    /// again if capture's next one has not come by then plus the wait.
    /// `pictures` are capture times, each marked cached or real. Returns the
    /// indices of the pictures that would have been given again.
    fn given_again(target_fps: u32, pictures: &[(Instant, bool)]) -> Vec<usize> {
        let mut cadence = CaptureCadence::default();
        let mut again = Vec::new();
        for (n, pair) in pictures.windows(2).enumerate() {
            let (at, cached) = pair[0];
            cadence.captured(at, cached);
            let wait = keyframe_flush_wait(target_fps, cached, cadence.pace());
            if pair[1].0 > at + ENCODE + wait {
                again.push(n);
            }
        }
        again
    }

    /// Real pictures every `frame`, off by up to a quarter frame (offsets in
    /// eighths of a frame). Gaps run from 0.75 to 1.5 frames. The 1.25- and
    /// 1.5-frame gaps come once per 12 pictures, rarer than the 8 gaps the
    /// pace remembers, so the 1.5-frame gap is longer than the pace when it
    /// comes: the wait needs its half frame of margin (1.0x fails here).
    fn moving(start: Instant, frame: Duration, count: u32) -> Vec<(Instant, bool)> {
        let eighth = frame / 8;
        let offsets = [0i32, 0, 2, 0, 0, -1, 0, 0, 0, 0, -2, 2];
        (0..count)
            .map(|n| {
                let at = start + frame * n;
                let at = match offsets[n as usize % offsets.len()] {
                    k if k >= 0 => at + eighth * k as u32,
                    k => at - eighth * (-k) as u32,
                };
                (at, false)
            })
            .collect()
    }

    #[test]
    fn a_moving_desktop_never_has_its_picture_given_again_at_60_50_or_30_fps() {
        let start = Instant::now() + Duration::from_secs(1);
        let us = Duration::from_micros;
        for (target_fps, frame, what) in [
            (60, us(16_667), "60 fps"),
            (60, us(20_000), "a 50 Hz display streamed at 60 fps"),
            (50, us(20_000), "50 fps"),
            (30, us(33_333), "30 fps"),
            (60, us(33_333), "30 fps content streamed at 60 fps"),
        ] {
            let pictures = moving(start, frame, 240);
            // The pipeline's first picture has no pace to go by. It is
            // encoded before any viewer arrives (see capture's IdleGate).
            let again: Vec<usize> = given_again(target_fps, &pictures)
                .into_iter()
                .filter(|&n| n > 0)
                .collect();
            assert!(again.is_empty(), "{what}: pictures {again:?} given again");
        }
    }

    #[test]
    fn motion_that_resumes_after_an_idle_spell_keeps_its_pace() {
        let start = Instant::now() + Duration::from_secs(1);
        for (target_fps, frame) in [
            (60, Duration::from_micros(16_667)),
            (60, Duration::from_micros(20_000)),
            (60, Duration::from_micros(33_333)),
            (30, Duration::from_micros(33_333)),
        ] {
            let mut pictures = moving(start, frame, 20);
            let last = pictures.last().unwrap().0;
            // Still for 750 ms, with the keepalive's cached resend, then
            // moving again at the same pace.
            pictures.push((last + Duration::from_millis(750), true));
            let resumed = last + Duration::from_millis(1500);
            pictures.extend(moving(resumed, frame, 20));
            // Judged from the first picture after the resend: the last one
            // before the idle spell is given again, as the desktop went
            // still after it.
            let resent = 20;
            let again: Vec<usize> = given_again(target_fps, &pictures)
                .into_iter()
                .filter(|&n| n > resent)
                .collect();
            assert!(
                again.is_empty(),
                "{target_fps} fps, {frame:?} frames: real pictures {again:?} given again"
            );
        }
        // Past a long idle spell the pace is forgotten: the target's again.
        let mut cadence = CaptureCadence::default();
        for (at, cached) in moving(start, Duration::from_micros(33_333), 10) {
            cadence.captured(at, cached);
        }
        cadence.captured(start + PACE_FORGOTTEN * 2, false);
        assert_eq!(cadence.pace(), None);
        assert_eq!(
            keyframe_flush_wait(60, false, cadence.pace()),
            crate::capture::frame_budget_for(60) * 3 / 2
        );
    }

    #[test]
    fn a_cached_picture_is_given_again_after_the_shortest_wait() {
        let start = Instant::now() + Duration::from_secs(1);
        for target_fps in [60, 50, 30] {
            let frame = crate::capture::frame_budget_for(target_fps);
            let mut pictures = moving(start, frame, 10);
            let last = pictures.last().unwrap().0;
            // A pointer redraw resends the cached picture after only 50 ms,
            // then the desktop stays still.
            pictures.push((last + Duration::from_millis(50), true));
            pictures.push((last + Duration::from_millis(800), true));
            let mut cadence = CaptureCadence::default();
            for &(at, cached) in &pictures[..pictures.len() - 1] {
                cadence.captured(at, cached);
            }
            assert_eq!(
                keyframe_flush_wait(target_fps, true, cadence.pace()),
                KEYFRAME_FLUSH_WAIT,
                "{target_fps} fps: a cached picture"
            );
            assert!(
                given_again(target_fps, &pictures).contains(&10),
                "{target_fps} fps: the redrawn picture was not given again"
            );
            // A real picture waits a frame and a half of the pace.
            assert_eq!(
                keyframe_flush_wait(target_fps, false, cadence.pace()),
                frame.max(cadence.pace().unwrap()) * 3 / 2,
                "{target_fps} fps: a real picture"
            );
        }
        // Past 75 fps a frame and a half is shorter than AMF's encode.
        assert_eq!(keyframe_flush_wait(120, false, None), KEYFRAME_FLUSH_WAIT);
    }

    #[test]
    fn the_kept_picture_is_given_again_before_the_deadline() {
        let (_producer, consumer) = crate::capture::frame_slot();
        let kept = std::sync::Arc::new(vec![0u8; 16]);
        let mut owed = OwedKeyframe::until(Instant::now() + Duration::from_secs(60));
        owed.picture = Some(raw(1, &kept));
        let started = Instant::now();
        let Next::Again(frame) = owed.next(&consumer) else {
            panic!("the picture was not given again");
        };
        assert_eq!(frame.frame_number, 1);
        assert_eq!(owed.given, 1);
        assert!(
            started.elapsed() >= KEYFRAME_FLUSH_WAIT,
            "it did not wait for capture first"
        );
    }

    #[test]
    fn the_kept_picture_is_not_given_again_after_the_deadline() {
        let (_producer, consumer) = crate::capture::frame_slot();
        let kept = std::sync::Arc::new(vec![0u8; 16]);
        let passed = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        let mut owed = OwedKeyframe::until(passed);
        owed.picture = Some(raw(1, &kept));
        assert!(matches!(owed.next(&consumer), Next::GaveUp));
        assert_eq!(owed.given, 0);
        assert_eq!(
            std::sync::Arc::strong_count(&kept),
            1,
            "the picture is let go"
        );
    }

    #[test]
    fn amf_options_keep_the_settings_the_ipad_decoder_needs() {
        let h264 = encoder_options("h264_amf");
        for (key, value) in [
            ("usage", "lowlatency"),
            ("profile", "constrained_baseline"),
            ("coder", "cavlc"),
            ("aud", "0"),
            ("header_spacing", "1"),
            ("rc", "cbr"),
        ] {
            assert_eq!(h264.get(key), Some(value), "h264_amf {key}");
        }
        let hevc = encoder_options("hevc_amf");
        for (key, value) in [
            ("usage", "lowlatency"),
            ("aud", "0"),
            ("header_insertion_mode", "idr"),
            ("rc", "cbr"),
        ] {
            assert_eq!(hevc.get(key), Some(value), "hevc_amf {key}");
        }
    }

    /// H.264 table A-1: 5.1 takes 983,040 blocks of 16x16 a second.
    #[test]
    fn amf_opens_with_the_level_for_the_size_and_the_rate() {
        ffmpeg_next::init().unwrap();
        let level = |name, (width, height), fps| {
            let context = ffmpeg_next::codec::context::Context::new();
            let mut encoder = context.encoder().video().unwrap();
            encoder.set_width(width);
            encoder.set_height(height);
            encoder.set_frame_rate(Some((fps, 1)));
            let options = super::open_options(name, &encoder);
            options.get("level").map(str::to_owned)
        };
        let own = (2752, 2064);
        assert_eq!(level("h264_amf", own, 60).as_deref(), Some("5.2"));
        assert_eq!(level("h264_amf", (1920, 1080), 60).as_deref(), Some("5.1"));
        assert_eq!(level("hevc_amf", own, 60), None);
    }

    #[test]
    fn the_declared_h264_level_is_the_best_amf_has_for_the_size_and_the_rate() {
        for (width, height, fps, level) in [
            (1920, 1080, 60, "5.1"),
            (1920, 1080, 120, "5.1"),
            (2048, 1536, 60, "5.1"),
            (2048, 1536, 120, "5.2"),
            (2420, 1668, 60, "5.1"),
            (2732, 2048, 60, "5.2"),
            (2732, 2048, 120, "5.2"),
            (3440, 1440, 60, "5.2"),
            (3840, 2160, 60, "5.2"),
            (5120, 2880, 60, "5.2"),
        ] {
            assert_eq!(
                h264_level(width, height, fps),
                level,
                "{width}x{height}@{fps}"
            );
        }
    }

    #[test]
    fn hevc_detection_matches_the_variant_table() {
        for h264 in ["h264_nvenc", "h264_amf", "h264_qsv", "libx264"] {
            assert!(!is_hevc_encoder(h264));
            let hevc = hevc_variant_of(h264).unwrap();
            assert!(is_hevc_encoder(hevc), "{hevc} must register as HEVC");
        }
    }

    /// The real encode stage on NVENC at 720p, fed a synthetic frame every
    /// 33 ms, with every thread's lines kept for the checks and echoed.
    #[cfg(any(windows, target_os = "linux"))]
    struct NativeStage {
        lines: std::sync::Arc<parking_lot::Mutex<Vec<u8>>>,
        shared: SharedControl,
        producer: FrameSlot,
        stage: std::thread::JoinHandle<Result<(), String>>,
        collector: std::thread::JoinHandle<()>,
        /// When each packet arrived, from `started`.
        packets: std::sync::Arc<parking_lot::Mutex<Vec<std::time::Duration>>>,
        /// When each keyframe arrived, from `started`.
        keyframes: std::sync::Arc<parking_lot::Mutex<Vec<std::time::Duration>>>,
        /// How many bytes each packet has.
        bytes: std::sync::Arc<parking_lot::Mutex<Vec<usize>>>,
        started: Instant,
        number: u64,
    }

    #[cfg(any(windows, target_os = "linux"))]
    impl NativeStage {
        fn start() -> Self {
            Self::start_with("h264_nvenc")
        }

        fn connect_viewer(shared: &SharedControl, encoder: &str) {
            // Without an iPad the encoder is put away every 5 s.
            struct Config;
            impl crate::transport::session::ConfigSource for Config {
                fn stream_config(&self) -> eternal_wire::v2::control::StreamConfig {
                    Default::default()
                }
                fn host_name(&self) -> String {
                    "TEST".into()
                }
            }
            use eternal_wire::v2::control::{self, ControlMessage, Hello2};
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 1,
                listen_port: 50000,
                decoder_caps: control::CAP_DECODE_H264 | control::CAP_DECODE_HEVC,
                feature_caps: 0,
                screen_px_w: 2732,
                screen_px_h: 2048,
                screen_pt_w: 1366,
                screen_pt_h: 1024,
                refresh_hz: 120,
                device_name: "Test iPad".into(),
                device_id: 0,
                preferred_fps: 120,
                auth_token: [0; 16],
                pairing_code: 0,
            });
            shared.session.lock().handle_control(
                crate::transport::link::PeerId::udp("10.0.0.5:50000".parse().unwrap()),
                0,
                hello,
                &Config,
                Instant::now(),
            );
            assert!(shared.client_connected());
            shared
                .hevc_enabled
                .store(is_hevc_encoder(encoder), Ordering::SeqCst);
        }

        fn start_with(encoder: &str) -> Self {
            use std::sync::Arc;
            let lines = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
            struct Sink(Arc<parking_lot::Mutex<Vec<u8>>>);
            impl Write for Sink {
                fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                    self.0.lock().extend_from_slice(buf);
                    std::io::stderr().write_all(buf)?;
                    Ok(buf.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            let writer = Arc::clone(&lines);
            tracing::subscriber::set_global_default(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_writer(move || Sink(Arc::clone(&writer)))
                    .finish(),
            )
            .expect("run this test on its own");
            ffmpeg_next::init().unwrap();

            let (producer, consumer) = crate::capture::frame_slot();
            let (tx, mut rx) = mpsc::channel(NAL_CHANNEL_CAPACITY);
            let shared = SharedControl::new(0, 8_000_000);
            shared.running.store(true, Ordering::SeqCst);
            Self::connect_viewer(&shared, encoder);
            PIPELINE_STATS.lock().mark_pipeline_started();
            let gpu = GpuInfo {
                encoder_name: encoder.to_string(),
                codec_display_name: codec_display_name_for(encoder).to_string(),
                ..GpuInfo::software_fallback()
            };
            let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
            let stage_shared = shared.clone();
            let stage = std::thread::spawn(move || {
                run_encode_stage(consumer, tx, stage_shared, gpu, generation)
                    .map_err(|e| e.to_string())
            });
            let started = Instant::now();
            let packets = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let keyframes = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let bytes = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let collector = {
                let bytes = Arc::clone(&bytes);
                let packets = Arc::clone(&packets);
                let keyframes = Arc::clone(&keyframes);
                std::thread::spawn(move || {
                    while let Some(nal) = rx.blocking_recv() {
                        let at = started.elapsed();
                        bytes.lock().push(nal.data.len());
                        packets.lock().push(at);
                        if nal.is_keyframe {
                            keyframes.lock().push(at);
                        }
                    }
                })
            };
            Self {
                lines,
                shared,
                producer,
                stage,
                collector,
                packets,
                keyframes,
                bytes,
                started,
                number: 0,
            }
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.lines.lock()).into_owned()
        }

        fn publish(&mut self) {
            let mut data = crate::capture::frame_buffer(1280 * 720 * 4);
            crate::capture::synthetic::render_synthetic_frame(&mut data, 1280, 720, self.number);
            self.producer.publish(crate::capture::RawFrame {
                frame_number: self.number,
                timestamp: Instant::now(),
                data: std::sync::Arc::new(data),
                width: 1280,
                height: 720,
                cached: false,
                #[cfg(target_os = "macos")]
                surface: None,
            });
            self.number += 1;
            std::thread::sleep(std::time::Duration::from_millis(33));
        }

        /// Publish until `needle` shows after byte `from` of the text, within
        /// `limit`. When it showed, to within a frame, and where.
        fn publish_until(
            &mut self,
            needle: &str,
            from: usize,
            limit: std::time::Duration,
        ) -> (std::time::Duration, usize) {
            let deadline = Instant::now() + limit;
            loop {
                if let Some(at) = self.text()[from..].find(needle) {
                    return (self.started.elapsed(), from + at);
                }
                assert!(
                    Instant::now() < deadline,
                    "no {needle:?} line:\n{}",
                    self.text()
                );
                self.publish();
            }
        }

        /// Packets that arrived between `from` and `to`.
        fn packets_between(&self, from: std::time::Duration, to: std::time::Duration) -> usize {
            self.packets
                .lock()
                .iter()
                .filter(|&&at| at > from && at < to)
                .count()
        }

        fn finish(self) -> String {
            self.producer.close();
            self.stage.join().unwrap().unwrap();
            self.collector.join().unwrap();
            String::from_utf8_lossy(&self.lines.lock()).into_owned()
        }
    }

    /// Native, for measurements: the real encode stage on
    /// `ETERNAL_MEASURE_ENCODER` (h264_nvenc unless set) with Smoother, while
    /// the screen shows 120 pictures a second, then a film with 60, a game
    /// with 85, the screen again and a film again.
    /// Prints a MEASURE line for each part: pictures a second and Mbit/s as
    /// they come out, and the longest gap between two pictures.
    /// `cargo test -p eternal-host --lib smoother_while_a_film_plays -- --ignored --nocapture`
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "native: measures a real encoder"]
    fn smoother_while_a_film_plays() {
        use std::time::Duration;
        const BPS: u32 = 15_000_000;
        const PART: Duration = Duration::from_secs(10);
        const PARTS: [u32; 5] = [120, 60, 85, 120, 60];
        let encoder = std::env::var("ETERNAL_MEASURE_ENCODER").unwrap_or("h264_nvenc".into());
        let mut random = 1u32;
        let screens: Vec<_> = (0..50)
            .map(|_| {
                let mut data = crate::capture::frame_buffer(1280 * 720 * 4);
                for block in data.chunks_mut(16) {
                    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    block.fill(96 + (random >> 26) as u8);
                }
                std::sync::Arc::new(data)
            })
            .collect();
        let mut stage = NativeStage::start_with(&encoder);
        let shared = stage.shared.clone();
        shared.target_fps.store(120, Ordering::SeqCst);
        shared.abr_current_bps.store(BPS, Ordering::SeqCst);
        {
            let mut picture = shared.picture.lock();
            picture.choose(Some(crate::picture::Picture::Smoother));
            picture.stream_started(BPS);
        }
        let mut due = Instant::now();
        let mut ends = vec![stage.started.elapsed()];
        for shown in PARTS {
            let end = due + PART;
            while due < end {
                stage.producer.publish(crate::capture::RawFrame {
                    frame_number: stage.number,
                    timestamp: due,
                    data: screens[stage.number as usize % screens.len()].clone(),
                    width: 1280,
                    height: 720,
                    cached: false,
                });
                stage.number += 1;
                if stage.number.is_multiple_of(60) {
                    shared.picture.lock().reported(due);
                }
                due += crate::capture::frame_budget_for(shown.min(shared.effective_fps()));
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            ends.push(stage.started.elapsed());
        }
        let (packets, bytes) = (stage.packets.lock().clone(), stage.bytes.lock().clone());
        let keyframes = stage.keyframes.lock().clone();
        let text = stage.finish();
        for (part, shown) in ends.windows(2).zip(PARTS) {
            let within = |at: &Duration| *at >= part[0] && *at < part[1];
            let first = packets.iter().position(within).unwrap_or(0);
            let count = packets.iter().filter(|at| within(at)).count();
            // The first 4 s settle: what comes is judged over 3.
            let settled = part[0] + Duration::from_secs(4);
            let sent: usize = packets
                .iter()
                .zip(&bytes)
                .filter(|(at, _)| within(at) && **at >= settled)
                .map(|(_, bytes)| bytes)
                .sum();
            let longest = packets[first..first + count]
                .windows(2)
                .map(|pair| pair[1] - pair[0])
                .max()
                .unwrap_or_default();
            eprintln!(
                "MEASURE {encoder}, {shown} shown: {:.1} a second, {:.1} Mbit/s, longest gap {} ms, {} keyframes",
                count as f64 / (part[1] - part[0]).as_secs_f64(),
                sent as f64 * 8.0 / 1e6 / (part[1] - settled).as_secs_f64(),
                longest.as_millis(),
                keyframes.iter().filter(|at| within(at)).count(),
            );
        }
        eprintln!(
            "MEASURE {encoder}: {} reopens, {} bitrate changes in place",
            text.matches("Reopened encoder session").count(),
            text.matches("bitrate without reopening").count(),
        );
    }

    /// Native, for measurements: the real encode stage on
    /// `ETERNAL_MEASURE_ENCODER` (h264_nvenc unless set), steered by the real
    /// ABR controller for `ETERNAL_MEASURE_MINUTES` (4) on a link that loses
    /// whatever the encoder sends above 11 Mbps: 10 Mbps holds, and each
    /// probe to 12 is lost. One receiver report a second.
    /// Prints a MEASURE line: steps, reopens and in-place changes a minute,
    /// and for each change the longest gap between packets in the next 2 s
    /// (the hitch) and the time to the next keyframe.
    /// `cargo test -p eternal-host --lib bitrate_steps_on_a_lossy_link -- --ignored --nocapture`
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "native: measures a real encoder for minutes"]
    fn bitrate_steps_on_a_lossy_link() {
        use std::time::Duration;
        let encoder =
            std::env::var("ETERNAL_MEASURE_ENCODER").unwrap_or_else(|_| "h264_nvenc".to_string());
        let minutes: u64 = std::env::var("ETERNAL_MEASURE_MINUTES")
            .ok()
            .and_then(|m| m.parse().ok())
            .unwrap_or(4);
        const CAPACITY: u32 = 11_000_000;
        let mut stage = NativeStage::start_with(&encoder);
        let mut abr = crate::transport::abr::AbrController::new(50_000_000, true);
        stage
            .shared
            .abr_current_bps
            .store(abr.current_bps(), Ordering::SeqCst);
        let (mut received, mut lost) = (0u32, 0u32);
        let mut changes = Vec::new();
        let end = stage.started + Duration::from_secs(minutes * 60);
        let mut next_report = stage.started + Duration::from_secs(1);
        let mut frames_at_report = stage.number;
        while Instant::now() < end {
            stage.publish();
            if Instant::now() < next_report {
                continue;
            }
            next_report += Duration::from_secs(1);
            // What the open session sends, as the encode loop records it.
            let rate = PIPELINE_STATS.lock().bitrate_bps.max(1);
            let over = rate.saturating_sub(CAPACITY) / 1_000;
            received += rate / 1_000 - over;
            lost += over;
            let report = eternal_wire::v2::control::ReceiverReport {
                frags_received: received,
                frags_lost: lost,
                ..Default::default()
            };
            // AFTER-ONLY begin: the encoder's cost of a step, which ABR reads.
            abr.encoder_reopens(
                stage
                    .shared
                    .encoder_reopens_for_bitrate
                    .load(Ordering::Relaxed),
            );
            // AFTER-ONLY end
            let frames_sent = u32::try_from(stage.number - frames_at_report).unwrap_or(u32::MAX);
            frames_at_report = stage.number;
            let decision = abr.on_report(&report, None, frames_sent, Instant::now());
            if decision.changed {
                stage
                    .shared
                    .abr_current_bps
                    .store(decision.target_bps, Ordering::SeqCst);
                changes.push(stage.started.elapsed());
            }
        }
        for _ in 0..30 {
            stage.publish();
        }
        let packets = stage.packets.lock().clone();
        let keyframes = stage.keyframes.lock().clone();
        let text = stage.finish();
        let reopens = text.matches("Reopened encoder session").count();
        let in_place = text.matches("bitrate without reopening").count()
            + text.matches("Updated software encoder bitrate").count();
        let mut hitches: Vec<u128> = Vec::new();
        let mut to_keyframe: Vec<u128> = Vec::new();
        for &change in &changes {
            let window: Vec<Duration> = packets
                .iter()
                .copied()
                .filter(|&at| {
                    at + Duration::from_millis(100) >= change
                        && at <= change + Duration::from_secs(2)
                })
                .collect();
            if let Some(gap) = window.windows(2).map(|pair| pair[1] - pair[0]).max() {
                hitches.push(gap.as_millis());
            }
            if let Some(key) = keyframes.iter().find(|&&at| at >= change) {
                to_keyframe.push((*key - change).as_millis());
            }
        }
        let summary = |values: &mut Vec<u128>| {
            values.sort();
            let at = |q: f64| {
                values
                    .get(((values.len() as f64 - 1.0) * q).round() as usize)
                    .copied()
            };
            (at(0.5), at(0.9), values.last().copied())
        };
        let per_minute = |count: usize| count as f64 / minutes as f64;
        eprintln!(
            "MEASURE encoder={encoder} minutes={minutes} steps={} steps_per_min={:.2} reopens={reopens} reopens_per_min={:.2} in_place={in_place} hitch_ms_p50_p90_max={:?} keyframe_after_change_ms_p50_p90_max={:?} packets={}",
            changes.len(),
            per_minute(changes.len()),
            per_minute(reopens),
            summary(&mut hitches),
            summary(&mut to_keyframe),
            packets.len(),
        );
        assert!(!changes.is_empty(), "ABR never stepped");
    }

    /// Native, on a PC with NVENC: the encode stage's first NVENC open is
    /// held for twice its limit (`ETERNAL_SIMULATE_STALL`). The stage streams
    /// on software once the first picture is due, gives the open up at its
    /// limit, closes the late NVENC session on its own thread, and then goes
    /// back to NVENC through an open in the background.
    /// `cargo test -p eternal-host --lib a_real_nvenc_open -- --ignored --nocapture`
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "native: needs an NVIDIA GPU"]
    fn a_real_nvenc_open_that_stalls_recovers_through_software() {
        use std::time::Duration;
        std::env::set_var("ETERNAL_SIMULATE_STALL", "encoder_open");
        let mut stage = NativeStage::start();
        let started = stage.started;
        // When each step's line first shows, to within a frame.
        let steps = [
            "streaming on libx264 while it opens in the background",
            "stall=encoder_open",
            "stall_ended=encoder_open",
            "Back on the preferred encoder",
        ];
        let mut seen: [Option<Duration>; 4] = [None; 4];
        while seen[3].is_none() {
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "the stage did not go back to NVENC:\n{}",
                stage.text()
            );
            stage.publish();
            let now = stage.text();
            for (step, at) in steps.iter().zip(seen.iter_mut()) {
                if at.is_none() && now.contains(step) {
                    *at = Some(started.elapsed());
                }
            }
        }
        for _ in 0..30 {
            stage.publish();
        }
        let [outwaited, stalled, ended, back] = seen.map(Option::unwrap);
        let first_packet = stage.packets.lock().first().copied().expect("no packet");
        // A picture throughout: x264 while the open was stuck, NVENC after.
        let on_x264 = stage.packets_between(outwaited + Duration::from_secs(1), ended);
        let on_nvenc = stage.packets_between(back, Duration::MAX);
        let text = stage.finish();
        let at = |needle: &str| {
            text.find(needle)
                .unwrap_or_else(|| panic!("no {needle:?} line:\n{text}"))
        };
        let order: Vec<usize> = steps.iter().map(|step| at(step)).collect();
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        let back_line = text[order[3]..].lines().next().unwrap();
        assert!(back_line.contains("h264_nvenc"), "{back_line}");
        assert!(
            text.contains("Opening the encoder in the background"),
            "the try froze the stream:\n{text}"
        );
        eprintln!(
            "first picture at {first_packet:?}, x264 from {outwaited:?}, stalled at {stalled:?}, \
             stall ended at {ended:?}, back on NVENC at {back:?}"
        );
        // The first picture well before the iPad's 10 s timeout: 3 s, then
        // libx264's open and first frame.
        assert!(
            outwaited >= Duration::from_secs(3) && outwaited < Duration::from_secs(5),
            "{outwaited:?}"
        );
        assert!(first_packet < Duration::from_secs(5), "{first_packet:?}");
        // Given up on at NVENC's 15 s limit; the held open returns at 30 s.
        assert!(
            stalled >= Duration::from_secs(15) && stalled < Duration::from_secs(18),
            "{stalled:?}"
        );
        assert!(ended >= Duration::from_secs(30), "{ended:?}");
        assert!(back < ended + Duration::from_secs(5), "{back:?}");
        eprintln!("packets: {on_x264} on x264 during the stall, {on_nvenc} on NVENC after");
        assert!(on_x264 >= 100, "{on_x264} packets while the open was stuck");
        assert!(on_nvenc >= 20, "{on_nvenc} packets after NVENC came back");
        let stats = PIPELINE_STATS.lock();
        assert_eq!(stats.codec_name, "H.264 (NVENC)");
        assert!(!stats.using_software_fallback);
    }

    /// Native, on a PC with NVENC: the first NVENC open takes 6 s, past the
    /// first picture's 3 s but within its 15 s limit. The stage streams on
    /// software from 3 s and switches to that same NVENC session when it
    /// opens, with no stall and no second open.
    /// `cargo test -p eternal-host --lib a_slow_real_nvenc_open -- --ignored --nocapture`
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "native: needs an NVIDIA GPU"]
    fn a_slow_real_nvenc_open_is_taken_once_it_opens() {
        use std::time::Duration;
        std::env::set_var("ETERNAL_SIMULATE_STALL", "encoder_open");
        std::env::set_var("ETERNAL_SIMULATE_STALL_MS", "6000");
        let mut stage = NativeStage::start();
        let (outwaited, from) = stage.publish_until(
            "streaming on libx264 while it opens in the background",
            0,
            Duration::from_secs(20),
        );
        let (switched, _) =
            stage.publish_until("in_background=true", from, Duration::from_secs(20));
        for _ in 0..30 {
            stage.publish();
        }
        let first_packet = stage.packets.lock().first().copied().expect("no packet");
        let on_x264 = stage.packets_between(outwaited + Duration::from_millis(500), switched);
        let after = stage.packets_between(switched, Duration::MAX);
        let text = stage.finish();
        eprintln!(
            "first picture at {first_packet:?}, x264 from {outwaited:?}, NVENC from {switched:?}; \
             {on_x264} packets on x264, {after} after"
        );
        assert!(first_packet < Duration::from_secs(5), "{first_packet:?}");
        assert!(
            switched >= Duration::from_secs(6) && switched < Duration::from_secs(8),
            "{switched:?}"
        );
        assert!(on_x264 >= 30, "{on_x264} packets on x264");
        assert!(after >= 20, "{after} packets on NVENC");
        let line = text
            .lines()
            .find(|line| line.contains("in_background=true"))
            .unwrap();
        assert!(line.contains("Reopened encoder session"), "{line}");
        assert!(line.contains("h264_nvenc"), "{line}");
        assert!(!text.contains("stall=encoder_open"), "{text}");
        // NVENC opened once: the session that went on in the background.
        assert_eq!(
            text.matches("Encoder opened").count(),
            2,
            "x264 and NVENC, once each:\n{text}"
        );
        let stats = PIPELINE_STATS.lock();
        assert_eq!(stats.codec_name, "H.264 (NVENC)");
        assert!(!stats.using_software_fallback);
    }

    /// Native, on a PC with NVENC: an ABR step's NVENC reopen
    /// is held for 10 s, so it is given up on at the 9 s reopen limit and
    /// the old session streams on. The lane clears 1 s later, before the
    /// first try would be due (2 s), and a bitrate change then reopens at
    /// once instead of waiting for it.
    /// `cargo test -p eternal-host --lib a_bitrate_change_after -- --ignored --nocapture`
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "native: needs an NVIDIA GPU"]
    fn a_bitrate_change_after_a_stalled_nvenc_reopen_clears_is_prompt() {
        use std::time::Duration;
        // As on an NVIDIA card that cannot change its bitrate live: there an
        // ABR step reopens NVENC, the reopen this test holds.
        LiveBitrate::NvencReconfig
            .refused()
            .store(true, Ordering::Relaxed);
        let mut stage = NativeStage::start();
        // NVENC streams before the ABR step. A first open slower than the
        // first picture's wait streams libx264 until NVENC's session, opened
        // in the background, takes over.
        let mut from = 0;
        let opened = loop {
            let (_, at) = stage.publish_until("Encoder opened", from, Duration::from_secs(20));
            if stage.text()[at..]
                .lines()
                .next()
                .unwrap()
                .contains("h264_nvenc")
            {
                break at;
            }
            from = at + 1;
        };
        for _ in 0..30 {
            stage.publish();
        }
        let text = stage.text();
        assert!(text[opened..]
            .lines()
            .next()
            .unwrap()
            .contains("h264_nvenc"));
        // Only calls from here on are held.
        std::env::set_var("ETERNAL_SIMULATE_STALL", "encoder_open");
        std::env::set_var("ETERNAL_SIMULATE_STALL_MS", "10000");
        let from = text.len();
        stage
            .shared
            .abr_current_bps
            .store(6_000_000, Ordering::SeqCst);
        let stepped = stage.started.elapsed();
        let (stalled, at) =
            stage.publish_until("stall=encoder_open", from, Duration::from_secs(20));
        // ABR steps back to the session's bitrate meanwhile: nothing is
        // left to reopen when the lane clears, but the try is owed.
        stage
            .shared
            .abr_current_bps
            .store(8_000_000, Ordering::SeqCst);
        let (ended, at) =
            stage.publish_until("stall_ended=encoder_open", at, Duration::from_secs(20));
        stage
            .shared
            .abr_current_bps
            .store(5_000_000, Ordering::SeqCst);
        let changed = stage.started.elapsed();
        let (reopened, _) = stage.publish_until("to=5000000", at, Duration::from_secs(10));
        for _ in 0..30 {
            stage.publish();
        }
        let on_old_session = stage.packets_between(stalled + Duration::from_millis(500), ended);
        let after = stage.packets_between(reopened, Duration::MAX);
        let text = stage.finish();
        eprintln!(
            "ABR step at {stepped:?}, given up on at {stalled:?}, stall ended at {ended:?}, \
             bitrate changed at {changed:?}, reopened at {reopened:?}; \
             {on_old_session} packets on the old session, {after} after"
        );
        // Given up on at the reopen limit, not the first open's 15 s.
        let held = stalled - stepped;
        assert!(
            held >= Duration::from_secs(9) && held < Duration::from_secs(11),
            "{held:?}"
        );
        assert!(
            on_old_session >= 5,
            "{on_old_session} packets on the old session"
        );
        // At once: well before the first try was due, 2 s after the stall.
        assert!(
            reopened - changed < Duration::from_millis(500),
            "{:?}",
            reopened - changed
        );
        assert!(reopened < stalled + Duration::from_secs(2), "{reopened:?}");
        assert!(after >= 20, "{after} packets after the reopen");
        let line = text
            .lines()
            .find(|line| line.contains("to=5000000"))
            .unwrap();
        assert!(line.contains("Reopened encoder session"), "{line}");
        assert!(line.contains("h264_nvenc"), "{line}");
    }
}
