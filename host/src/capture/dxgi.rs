//! Windows capture backend: DXGI Desktop Duplication, cursor compositing,
//! and display-output enumeration. Everything Win32 in the capture stage
//! lives here; the portable loop policy (pacing, target resolution, virtual
//! display reconciliation) stays in the parent module.

mod hdr;
mod settle;

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::{debug, error, info, warn};
use windows::core::Interface;

mod virtual_only;

use super::listing::Judged;
use super::recovery::{
    note_capture_resumed, note_gpu_outcome, CaptureBlock, CaptureUnavailable, LossRecovery,
    LossStep, OpenStep, Reopen, LOSS_GIVE_UP,
};
use super::rotation::Rotation;
use super::{
    acquired, client_connected, composite_pointer, frame_budget_for, frame_buffer, heartbeat,
    idle_heartbeat, keepalive_allowed, keepalive_due, nap_unless, pointer_apart, pointer_place,
    read_back_image, reconcile_virtual_display, recovery_poll, redraw_cached, resolve_target,
    Acquired, FrameSlot, FrameUse, IdleGate, OutputInfo, Pace, Picture, PointerPlace, RawFrame,
    Redraw, StartPicture, ACQUIRE_TIMEOUT_MS, FPS_WINDOW, FRAME_PADDING, PICTURE_HOLD,
};
use crate::control::{CaptureTarget, SharedControl};
use crate::gpu_preference::Outcome;
use crate::stall::{Call, Stall};
use crate::supervisor::Publisher;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ADAPTER_DESC1, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_NOT_FOUND, DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_DESC,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
};

/// Parse a null-terminated UTF-16 fixed array (DXGI `DeviceName` / `Description`) to a String.
fn utf16_to_string(buf: &[u16]) -> String {
    String::from_utf16_lossy(
        &buf.iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<_>>(),
    )
}

/// Every desktop-attached display output across all adapters, from a fresh
/// factory. Read-only. Never panics — on any DXGI error it returns whatever
/// was discovered so far (possibly empty). Through [`super::listing`].
pub(super) fn outputs(judged: Judged) -> Vec<OutputInfo> {
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(error) => {
            warn!(error = %error, "CreateDXGIFactory1 failed during output enumeration");
            return Vec::new();
        }
    };
    list_outputs(&factory, judged)
        .0
        .into_iter()
        .map(|listed| listed.info)
        .collect()
}

/// A desktop-attached output with the adapter and output objects it was
/// listed from. Capture opens these objects rather than looking the
/// output up again by its ordinals.
pub(super) struct Listed {
    pub(super) info: OutputInfo,
    adapter: IDXGIAdapter1,
    output: IDXGIOutput,
}

/// Every desktop-attached output, and how many adapters were listed.
/// Through [`super::listing`], which judges what it lists.
pub(super) fn list_outputs(factory: &IDXGIFactory1, _: Judged) -> (Vec<Listed>, u32) {
    let mut outputs = Vec::new();

    let mut adapter_index = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
            Ok(a) => a,
            Err(_) => break,
        };
        let (adapter_name, adapter_luid) = match unsafe { adapter.GetDesc1() } {
            Ok(desc) => (utf16_to_string(&desc.Description), adapter_id(desc)),
            Err(_) => (String::new(), (0, 0)),
        };

        let mut output_index = 0u32;
        loop {
            let output = match unsafe { adapter.EnumOutputs(output_index) } {
                Ok(o) => o,
                Err(_) => break,
            };
            if let Ok(desc) = unsafe { output.GetDesc() } {
                if desc.AttachedToDesktop.as_bool() {
                    let r = desc.DesktopCoordinates;
                    outputs.push(Listed {
                        info: OutputInfo {
                            adapter_index,
                            output_index,
                            device_name: utf16_to_string(&desc.DeviceName),
                            width: (r.right - r.left).max(0) as u32,
                            height: (r.bottom - r.top).max(0) as u32,
                            left: r.left,
                            top: r.top,
                            is_primary: r.left == 0 && r.top == 0,
                            adapter_name: adapter_name.clone(),
                            adapter_id: adapter_luid,
                        },
                        adapter: adapter.clone(),
                        output,
                    });
                }
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    (outputs, adapter_index)
}

const IDLE_TEARDOWN_DELAY: Duration = Duration::from_secs(5);

enum ActiveExit {
    Stop,
    Idle,
    HdrUnavailable(windows::core::Error),
}

/// Enumerate adapters, select the output to duplicate, create duplication,
/// and pull frames at the target fps. Waits without allocating D3D11/DXGI
/// resources while no iPad is connected, and releases them after an idle
/// grace once the iPad leaves. Runs on a blocking thread — never call from async context.
pub fn run_capture_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Capture the target once for this generation so an idle teardown/reopen
    // never silently switches to a pending Settings change without a restart.
    let requested_target = shared.capture_target.lock().clone();
    if e2e_virtual_only() {
        info!("E2E virtual-only capture: only the virtual display alone is ever opened");
        // The runner checks the build for this text before it starts one.
        #[cfg(all(feature = "usb-direct", feature = "test-hooks"))]
        info!("EM_FIXTURE_USB_DIRECT_VIRTUAL_ONLY_V5 virtual-only capture, temporary pairings and temporary display modes built in");
    }
    // Reconcile once before the idle wait so a stuck second screen is cleaned
    // up without waiting for an iPad to connect.
    if reconcile_virtual_display(&requested_target, Publisher::new(&shared, generation)).is_none() {
        return Ok(());
    }
    capture_until_stop(|allow_hdr| {
        let mut announced = false;
        while super::capture_is_current(&shared, generation)
            && !client_connected(&shared)
            && shared.vdd_output.lock().is_none()
        {
            if !announced
                && e2e_virtual_only()
                && matches!(shared.presence(), crate::control::Presence::Nobody)
            {
                info!(
                    generation,
                    "E2E_VIRTUAL_CAPTURE_WAITING pid={}",
                    std::process::id()
                );
                announced = true;
            }
            idle_heartbeat(&shared, crate::clock::host_now_us() / 1000);
            std::thread::sleep(Duration::from_millis(50));
        }
        if !super::capture_is_current(&shared, generation) {
            return Ok(ActiveExit::Stop);
        }
        let mut session = None;
        let result = run_active_capture_loop(
            slot,
            shared.clone(),
            generation,
            frame_number,
            &requested_target,
            &mut session,
            allow_hdr,
        );
        if let Some(session) = session {
            let exit = match &result {
                Ok(ActiveExit::Idle) => Some(true),
                Ok(ActiveExit::Stop) => Some(false),
                Ok(ActiveExit::HdrUnavailable(_)) | Err(_) => None,
            };
            let end = virtual_only::end(exit, !super::capture_is_current(&shared, generation));
            info!(generation, "{} session={session}", end.marker());
        }
        result
    })
}

type CaptureError = Box<dyn std::error::Error + Send + Sync>;

fn capture_until_stop(
    mut capture: impl FnMut(bool) -> Result<ActiveExit, CaptureError>,
) -> Result<(), CaptureError> {
    let mut allow_hdr = true;
    loop {
        match capture(allow_hdr)? {
            ActiveExit::Stop => return Ok(()),
            ActiveExit::HdrUnavailable(error) if !allow_hdr => return Err(error.into()),
            // The frame has been released and the active loop has dropped
            // the duplication and its device. Keep the slot and session alive.
            ActiveExit::HdrUnavailable(error) => {
                warn!(%error, "HDR surfaces unavailable; reopening with standard duplication");
                allow_hdr = false;
            }
            ActiveExit::Idle => {
                allow_hdr = true;
                info!("Released idle DXGI capture device (no client connected)");
            }
        }
    }
}

/// A concrete output returned for a managed screen always requires binding.
/// The worker can discard or replace its cached name after reconciliation.
fn managed_screen(requested: &CaptureTarget, resolved: &CaptureTarget) -> bool {
    matches!(
        (requested, resolved),
        (CaptureTarget::VirtualExtended, CaptureTarget::Output(_))
    )
}

fn run_active_capture_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
    requested_target: &CaptureTarget,
    session: &mut Option<String>,
    allow_hdr: bool,
) -> Result<ActiveExit, Box<dyn std::error::Error + Send + Sync>> {
    let publisher = Publisher::new(&shared, generation);
    // The capture adapter FOLLOWS the chosen output (which may differ from the
    // encoder-detection adapter on a multi-GPU system); the encoder stays vendor-based
    // and independent.
    // Turn the virtual display on/off to match the request before enumerating, so the
    // managed virtual output only exists while we're capturing it (and only while an iPad
    // is connected).
    let Some(target) = reconcile_virtual_display(requested_target, publisher) else {
        return Ok(ActiveExit::Stop);
    };
    let second_screen = managed_screen(requested_target, &target);
    if !client_connected(&shared) && !second_screen {
        // Wait without allocating D3D11/DXGI or waking the encoder while the
        // virtual display finishes turning off in the background.
        while super::capture_is_current(&shared, generation)
            && !client_connected(&shared)
            && shared.vdd_output.lock().is_some()
        {
            idle_heartbeat(&shared, crate::clock::host_now_us() / 1000);
            std::thread::sleep(Duration::from_millis(50));
        }
        if !super::capture_is_current(&shared, generation) {
            return Ok(ActiveExit::Stop);
        }
        if !client_connected(&shared) {
            return Ok(ActiveExit::Idle);
        }
    }
    // Virtual-only, and a managed second screen in every build: the display
    // is the one the configuration shows, read before the factory is made,
    // so the factory sees any change after it. Windows can give the name
    // reconciled a moment ago to a PC's monitor, or drop it, by now: a
    // lookup by name would capture that monitor, or the primary.
    let recheck = if e2e_virtual_only() {
        Some(virtual_only::Recheck::Always)
    } else if second_screen {
        Some(virtual_only::Recheck::WhenStale)
    } else {
        None
    };
    let e2e_gate = recheck == Some(virtual_only::Recheck::Always);
    let display = if let Some(recheck) = recheck {
        let reconciled = match &target {
            CaptureTarget::Output(name) if second_screen => Some(name.as_str()),
            _ => None,
        };
        let display = virtual_only::sole_virtual(display_paths().as_deref())
            .and_then(|display| virtual_only::reconciled(reconciled, &display).map(|()| display))
            .map_err(|refusal| {
                let device = reconciled.unwrap_or("the capture target");
                refused(recheck, virtual_only::Moment::BeforeOpen, device, refusal)
            })?;
        Some((recheck, display))
    } else {
        None
    };
    // DXGI factories snapshot adapters at creation. Enable the driver first,
    // then enumerate and open the chosen output from the same fresh factory.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let (listed, adapters) = super::listing::listed(publisher, &factory);
    let outputs: Vec<OutputInfo> = listed.iter().map(|listed| listed.info.clone()).collect();
    for o in &outputs {
        info!(
            device = %o.device_name,
            adapter = %o.adapter_name,
            width = o.width,
            height = o.height,
            primary = o.is_primary,
            "Discovered display output"
        );
    }

    // Capture retries every few seconds while no output exists; say so once.
    static NO_OUTPUTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !outputs.is_empty() && NO_OUTPUTS.swap(false, Ordering::Relaxed) {
        info!(outputs = outputs.len(), "A display output is back");
    }
    let index = if let Some((recheck, display)) = &display {
        // Never the primary or another output in its place.
        let interfaces: Vec<_> = listed
            .iter()
            .map(|entry| {
                if !entry
                    .info
                    .device_name
                    .eq_ignore_ascii_case(&display.gdi_name)
                {
                    return None;
                }
                let desc = unsafe { entry.output.GetDesc() }.ok()?;
                monitor_interface(&desc, &entry.info.device_name)
            })
            .collect();
        let candidates: Vec<_> = outputs
            .iter()
            .zip(&interfaces)
            .map(|(info, interface)| listed_output(info, interface.as_deref()))
            .collect();
        virtual_only::bind(display, &candidates).map_err(|refusal| {
            refused(
                *recheck,
                virtual_only::Moment::BeforeOpen,
                &display.gdi_name,
                refusal,
            )
        })?
    } else {
        // No output listed is a display change the stage waits out, not a failure.
        let Some(index) = resolve_target(&outputs, &target) else {
            if !NO_OUTPUTS.swap(true, Ordering::Relaxed) {
                info!(
                    adapters,
                    "No display is attached to the desktop, as while a laptop's lid is closed or the screens are off"
                );
            }
            return Err(Box::new(no_output_listed(adapters)));
        };
        index
    };
    let Listed {
        info: chosen,
        adapter,
        output,
    } = listed
        .into_iter()
        .nth(index)
        .expect("resolved from this list");
    let mut gate = display.map(|(recheck, display)| VirtualGate {
        display,
        recheck,
        adapter: luid(chosen.adapter_id),
        factory: factory.clone(),
        output: output.clone(),
        checked: None,
    });
    let adapter_name = chosen.adapter_name.clone();
    let capture_label = format!(
        "{} ({}x{})",
        chosen.device_name, chosen.width, chosen.height
    );
    info!(
        device = %chosen.device_name,
        adapter = %adapter_name,
        width = chosen.width,
        height = chosen.height,
        "Capture: selected display output"
    );

    info!(adapter = %adapter_name, "Capture using adapter");
    // The mirror's card, by LUID, for the graphics card checks.
    let mirror_card = unsafe { adapter.GetDesc1() }
        .ok()
        .filter(|_| !second_screen)
        .map(|desc| crate::gpu_preference::Adapter {
            id: adapter_id(desc),
            name: adapter_name.clone(),
        });
    publisher.publish(|stats| {
        stats.set_gpu_name(adapter_name.clone());
        stats.set_capture_display(capture_label);
    });

    // --- Create D3D11 device on the selected adapter ---
    let device = {
        let _call = super::second_screen::driver_call(&shared, generation);
        create_device(adapter, super::hold_watchdog(&shared, generation))??
    };
    info!("D3D11 device created");

    // --- Get immediate device context ---
    let device_context: ID3D11DeviceContext = unsafe { device.GetImmediateContext()? };

    // --- Duplicate the output ---
    let mut output1: IDXGIOutput1 = output.cast()?;
    // Do not retry HDR on ACCESS_LOST after falling back to standard duplication.
    let try_hdr = allow_hdr && !second_screen;
    still_virtual(
        gate.as_mut(),
        &chosen.device_name,
        virtual_only::Moment::BeforeOpen,
    )?;
    if e2e_gate {
        info!(
            device = chosen.device_name.as_str(),
            "E2E virtual-only capture: opening the virtual display"
        );
    }
    // `None` only between releasing a lost duplication and creating its
    // replacement inside the ACCESS_LOST handler.
    let (first, mut mapper) = {
        let _call = super::second_screen::driver_call(&shared, generation);
        duplicate_output(
            &output1,
            &device,
            try_hdr,
            super::hold_watchdog(&shared, generation),
        )?
        .inspect_err(|error| {
            if error.code() == DXGI_ERROR_UNSUPPORTED {
                let card = mirror_card.as_ref().map(|card| card.id);
                check_gpu(&output1, &shared, generation, card);
            }
        })
        .map_err(blocked_or_error)?
    };
    let mut duplication = Some(first);
    if !super::capture_is_current(&shared, generation) {
        // Let go of the display at once: Windows allows one duplication of
        // it, and the next pipeline wants it.
        return Ok(ActiveExit::Stop);
    }
    // Nothing duplicated while the display changed is ever read.
    still_virtual(
        gate.as_mut(),
        &chosen.device_name,
        virtual_only::Moment::Handoff,
    )?;
    *shared.display_monitor.lock() = None;
    let mut last_white = None;
    info!("Desktop duplication active");
    if e2e_gate {
        let id = virtual_only::session_id(
            std::process::id(),
            VIRTUAL_SESSIONS.fetch_add(1, Ordering::Relaxed) + 1,
        );
        let viewer = {
            let connection = shared.session.lock();
            match connection.presence() {
                crate::control::Presence::Watching { heard: true } => connection.session_id(),
                _ => None,
            }
        }
        .unwrap_or_default();
        info!(
            device = chosen.device_name.as_str(),
            generation, "E2E_VIRTUAL_CAPTURE_ACTIVE session={id} viewer={viewer}"
        );
        *session = Some(id);
    }
    note_gpu_outcome(&shared, Outcome::Worked);
    if !second_screen {
        super::note_mirror_works(&shared, mirror_card.as_ref());
    }

    // --- Query desktop dimensions from duplication ---
    // These are `mut` because a mid-stream resolution change surfaces as ACCESS_LOST; the error
    // handler re-reads the geometry and rebuilds the staging texture / CPU buffer below.
    let dupl_desc = unsafe { duplication.as_ref().expect("just created").GetDesc() };
    // `ModeDesc` is the desktop's size, upright, as measured on an RTX
    // 5080. A screen turned in Windows' display settings is duplicated as
    // the display scans it out, its sides swapped for a quarter turn (see
    // `Rotation`): the staging texture starts at that size. CopyResource
    // copies nothing between textures of different sizes, so an image
    // acquired at another size rebuilds it at the image's. Frames are read
    // back upright, at the desktop's size the pointer and input use.
    let mut frame_width = dupl_desc.ModeDesc.Width;
    let mut frame_height = dupl_desc.ModeDesc.Height;
    let mut rotation = Rotation::from_dxgi(dupl_desc.Rotation.0);
    // The mode the duplication last reported, for the ACCESS_LOST handler
    // to tell a change from it: the frames' size may be the image's instead.
    let mut mode = (frame_width, frame_height);
    let (mut tex_width, mut tex_height) = rotation.duplicated((frame_width, frame_height));
    info!(
        width = frame_width,
        height = frame_height,
        ?rotation,
        refresh_hz = note_screen_rate(publisher, &dupl_desc),
        "Desktop duplication dimensions"
    );
    if second_screen {
        // The size the second screen is at, for the app; a resize updates it.
        super::note_vdd_size(publisher, &chosen.device_name, (frame_width, frame_height));
    }
    if frame_width == 0 || frame_height == 0 {
        return Err(format!(
            "Desktop duplication reported invalid dimensions {frame_width}x{frame_height}"
        )
        .into());
    }

    // Publish the output's desktop-space rect for the input relay: the iPad's
    // normalized touches map onto exactly this rectangle. DesktopCoordinates
    // (not ModeDesc) is authoritative — under DPI virtualization the two can
    // differ, and injected coordinates live in desktop space. On a turned
    // screen both are the upright desktop's size (measured on an RTX 5080).
    let mut desk_changes = crate::arrangement::changes();
    publish_capture_geometry(&output1, publisher);

    // --- Create staging texture for CPU readback (reused every frame) ---
    let mut staging_texture = create_staging(&device, tex_width, tex_height)?;
    info!("Staging texture created for CPU readback");

    let mut row_bytes = (frame_width * 4) as usize;
    let mut frame_bytes = row_bytes * frame_height as usize;
    // Buffer recycling (see synthetic.rs): steady state re-uses one buffer.
    let mut spare: Option<Arc<Vec<u8>>> = None;
    // The last published frame, shared for keepalive resends without a copy.
    // Starts as a black frame so a static screen still yields a startup IDR.
    let mut last_frame: Arc<Vec<u8>> = Arc::new(frame_buffer(frame_bytes));

    // --- Capture loop state ---
    let mut frame_timestamps: VecDeque<Instant> = VecDeque::with_capacity(FPS_WINDOW + 1);
    let mut dirty_rect_buf: Vec<RECT> = Vec::with_capacity(64);
    // Time of the last frame handed downstream — drives the idle keepalive (T1d).
    let mut last_send = Instant::now();
    let mut published = false;
    let mut last_look: Option<Instant> = None;

    // Desktop Duplication never bakes the mouse cursor into the desktop image — it sends
    // the position every frame and the shape only when it changes. Cache the shape and
    // composite it into each frame so the cursor is visible on the iPad.
    let mut cursor = CursorState::default();
    let mut cursor_visible = false;
    let mut cursor_x: i32 = 0;
    let mut cursor_y: i32 = 0;
    let mut recovery = LossRecovery::default();
    let mut resumed = false;
    let mut idle = IdleGate::new();
    let mut idle_since: Option<Instant> = None;
    let mut picture = Picture::default();
    let mut start_picture = StartPicture::new(Instant::now());
    let mut pace = Pace::default();
    // ACCESS_LOST from a call after the acquire (ReleaseFrame, the staging
    // Map). It is handled as if the next acquire had returned it: before,
    // it ended the capture loop and restarted the pipeline.
    let mut lost_after_acquire: Option<windows::core::Error> = None;
    // Whether `last_frame` has the pointer drawn in: it has unless the
    // client draws the pointer itself (`SharedControl::client_draws_pointer`).
    let mut last_frame_has_pointer = true;
    // Where Windows puts the pointer (`pointer_place`): into the picture on
    // the second screen without the driver's hardware cursor, or for an
    // image too large for it, and then nothing else draws one. Where the
    // running driver can't be told, as 0.3.4: no pointer messages.
    let driver = if second_screen {
        super::running_driver_cursor(&shared)
    } else {
        crate::vdd_settings::DriverCursor::Unknown
    };
    let withheld = second_screen && driver == crate::vdd_settings::DriverCursor::Unknown;
    let place_of = |cursor: &CursorState| pointer_place(second_screen, driver, cursor.size());
    let mut place;
    shared.pointer.set_withheld(publisher, withheld);
    // The feed outlives this capture: a position from the output captured
    // before (the mirror a second screen starts from) would be drawn on this
    // one until Desktop Duplication reports its own, which it does once the
    // pointer is on this output.
    shared.pointer.set_position(
        publisher,
        super::pointer::Position {
            visible: false,
            x: 0,
            y: 0,
            host_time_us: crate::clock::host_now_us(),
        },
    );

    loop {
        if !shared.running.load(Ordering::SeqCst)
            || !crate::supervisor::generation_is_current(generation)
        {
            info!("Capture loop stopping on running=false");
            break;
        }
        heartbeat(&shared.hb_capture_loop_ms);
        // Windows doesn't interrupt capture for every move of a screen.
        let changes = crate::arrangement::changes();
        if changes != desk_changes {
            desk_changes = changes;
            publish_capture_geometry(&output1, publisher);
        }
        if picture.held_too_long(Instant::now(), second_screen) {
            info!(
                device = %chosen.device_name,
                held_s = PICTURE_HOLD.as_secs(),
                "The second screen showed no new image since its duplication came back — opening it again"
            );
            return Err(Box::new(Reopen {
                detail: format!(
                    "no new image from {} since its duplication came back",
                    chosen.device_name
                ),
            }));
        }

        if client_connected(&shared) {
            idle_since = None;
        } else {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= IDLE_TEARDOWN_DELAY && shared.vdd_output.lock().is_none() {
                return Ok(ActiveExit::Idle);
            }
        }

        let wait = idle.wait_before_acquire(client_connected(&shared), Instant::now());
        if !wait.is_zero() {
            // Nobody is watching. Waiting (instead of acquiring and dropping
            // frames) keeps desktop changes pending for the next acquire.
            let deadline = Instant::now() + wait;
            while Instant::now() < deadline
                && !client_connected(&shared)
                && shared.running.load(Ordering::SeqCst)
                && crate::supervisor::generation_is_current(generation)
            {
                idle_heartbeat(&shared, crate::clock::host_now_us() / 1000);
                std::thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50)),
                );
            }
            continue;
        }

        // An iPad that draws the pointer gets a picture without it; any
        // other client, or none, one with it. The staging texture still
        // holds the last desktop image, so the cached frame is redrawn from
        // it when the connected client's answer differs from the cache's.
        place = place_of(&cursor);
        let draws_pointer = pointer_apart(shared.client_draws_pointer(), place);
        if !client_connected(&shared) || !picture.real() || last_frame_has_pointer == draws_pointer
        {
            published = false;
        }
        if picture.seen_image && last_frame_has_pointer == draws_pointer {
            let mut pixel_buf = frame_buffer(frame_bytes);
            // A lost duplication goes to the handler below, which keeps the
            // cache; the rebuild is tried again after it.
            let copied = redraw_cached(
                lost_after_acquire.is_some(),
                || {
                    copy_staging(
                        &device_context,
                        &staging_texture,
                        (tex_width, tex_height),
                        rotation,
                        row_bytes,
                        &mut pixel_buf,
                    )
                },
                |error| error.code() == DXGI_ERROR_ACCESS_LOST,
            )?;
            match copied {
                Redraw::Later => {}
                Redraw::Lost(error) => lost_after_acquire = Some(error),
                Redraw::Copied => {
                    if composite_pointer(draws_pointer, place, cursor_visible, cursor.has_shape) {
                        draw_cursor(
                            &mut pixel_buf,
                            frame_width,
                            frame_height,
                            row_bytes,
                            &cursor,
                            cursor_x,
                            cursor_y,
                        );
                    }
                    spare = None;
                    last_frame = Arc::new(pixel_buf);
                    last_frame_has_pointer = !draws_pointer;
                    if client_connected(&shared) {
                        still_virtual(
                            gate.as_mut(),
                            &chosen.device_name,
                            virtual_only::Moment::Frame,
                        )?;
                        resend_last_frame(
                            slot,
                            publisher,
                            frame_number,
                            &mut last_send,
                            &last_frame,
                            (frame_width, frame_height),
                        );
                    }
                }
            }
        }

        // A bound display (virtual-only or a second screen) never: GDI
        // reads whatever is at the output's old place now.
        if gate.is_none() && start_picture.due(picture.real(), second_screen, Instant::now()) {
            let pixels = duplication
                .as_ref()
                .and_then(|_| read_screen_gdi(&output1, (frame_width, frame_height)));
            if let Some(pixels) = pixels {
                info!(
                    device = %chosen.device_name,
                    "Desktop duplication gave no image yet — starting from the screen's picture"
                );
                spare = None;
                last_frame = Arc::new(pixels);
                last_frame_has_pointer = false;
                picture.cached();
                let now = Instant::now();
                if idle.on_frame(client_connected(&shared), now) == FrameUse::Publish {
                    if !super::note_frame(publisher, (frame_width, frame_height)) {
                        return Ok(ActiveExit::Stop);
                    }
                    *frame_number += 1;
                    slot.publish(RawFrame {
                        frame_number: *frame_number,
                        timestamp: now,
                        data: Arc::clone(&last_frame),
                        width: frame_width,
                        height: frame_height,
                        cached: true,
                    });
                    last_send = now;
                }
            }
        }

        let frame_start = Instant::now();
        let frame_budget = frame_budget_for(shared.effective_fps());
        // Half the frame budget, clamped: at 60 fps this is the classic 8 ms;
        // high-rate modes (ETERNAL_FPS=120) must not block a whole 16 ms in
        // AcquireNextFrame, and below 4 ms the wakeups outrun the compositor.
        let acquire_timeout_ms =
            ((frame_budget.as_millis() as u32) / 2).clamp(4, ACQUIRE_TIMEOUT_MS);

        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_resource: Option<IDXGIResource> = None;

        let acquire_start = Instant::now();
        let dupl = duplication
            .as_ref()
            .expect("the ACCESS_LOST handler re-creates the duplication before continuing");
        let hr = match lost_after_acquire.take() {
            Some(lost) => Err(lost),
            None => unsafe {
                dupl.AcquireNextFrame(acquire_timeout_ms, &mut frame_info, &mut desktop_resource)
            },
        };
        let acquire_us = acquire_start.elapsed().as_micros();
        let looked = Instant::now();
        let since_last_look = looked.duration_since(last_look.replace(looked).unwrap_or(looked));
        if hr.is_ok()
            || hr
                .as_ref()
                .is_err_and(|e| e.code() == DXGI_ERROR_WAIT_TIMEOUT)
        {
            // A frame or an idle timeout proves the duplication works.
            if let Some((losses, took)) = recovery.healthy(acquire_start) {
                info!(
                    losses,
                    took_ms = took.as_millis() as u64,
                    "Desktop duplication recovered"
                );
                if second_screen {
                    shared.sharp_text.begin();
                }
                resumed = false;
            }
            if !resumed {
                note_capture_resumed(publisher);
                resumed = true;
            }
        }

        match hr {
            Ok(()) => {
                *frame_number += 1;
                if !super::second_screen::PROOF_NEEDS_IMAGE {
                    super::second_screen::note_image(&shared, generation);
                }

                // --- Track cursor shape/position (must read shape before ReleaseFrame) ---
                // The shape is always read: its size decides whether Windows
                // draws it into the picture.
                let new_shape = frame_info.PointerShapeBufferSize > 0
                    && cursor.update_shape(dupl, frame_info.PointerShapeBufferSize);
                place = place_of(&cursor);
                if new_shape && place == PointerPlace::Apart {
                    if let Some(image) = super::pointer::convert_shape(
                        cursor.shape_type,
                        cursor.width,
                        cursor.height,
                        cursor.pitch,
                        cursor.hot,
                        &cursor.shape,
                    ) {
                        shared.pointer.set_shape(publisher, image);
                    }
                }
                if frame_info.LastMouseUpdateTime != 0 || new_shape {
                    if frame_info.LastMouseUpdateTime != 0 {
                        cursor_visible = frame_info.PointerPosition.Visible.as_bool();
                        cursor_x = frame_info.PointerPosition.Position.x;
                        cursor_y = frame_info.PointerPosition.Position.y;
                    }
                    let position = super::pointer::Position {
                        // Only a pointer Windows keeps apart is shown apart.
                        visible: cursor_visible && place == PointerPlace::Apart,
                        x: cursor_x,
                        y: cursor_y,
                        host_time_us: crate::clock::host_now_us(),
                    };
                    shared.pointer.set_position(publisher, position);
                }

                // --- Get dirty rect count ---
                let dirty_count = get_dirty_rect_count(dupl, &frame_info, &mut dirty_rect_buf);

                // --- Rolling FPS (60-frame window) ---
                let now = Instant::now();
                frame_timestamps.push_back(now);
                if frame_timestamps.len() > FPS_WINDOW {
                    frame_timestamps.pop_front();
                }
                let rolling_fps = if frame_timestamps.len() >= 2 {
                    let window = frame_timestamps
                        .back()
                        .unwrap()
                        .duration_since(*frame_timestamps.front().unwrap());
                    let secs = window.as_secs_f64();
                    if secs > 0.0 {
                        (frame_timestamps.len() - 1) as f64 / secs
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };

                debug!(
                    frame = *frame_number,
                    dirty_rects = dirty_count,
                    last_present = frame_info.LastPresentTime,
                    accumulated = frame_info.AccumulatedFrames,
                    acquire_us = acquire_us,
                    fps = format!("{rolling_fps:.1}"),
                    "Frame acquired"
                );

                if second_screen && frame_info.LastPresentTime != 0 {
                    shared.sharp_text.shown(
                        frame_info.AccumulatedFrames,
                        since_last_look,
                        frame_budget,
                    );
                }

                // --- Copy desktop texture to staging and read pixels into a
                // recycled buffer (the readback is the ONLY full-frame copy) ---
                // A pointer-only update needs no new frame when the iPad
                // draws the pointer: the transport sends the position.
                match acquired(
                    frame_info.LastPresentTime,
                    picture.seen_image,
                    draws_pointer,
                ) {
                    Acquired::ReadBack => {}
                    skip => {
                        if let Err(error) = unsafe { dupl.ReleaseFrame() } {
                            lost_after_acquire = Some(access_lost_or(error)?);
                            continue;
                        }
                        if skip == Acquired::PointerOnly
                            && client_connected(&shared)
                            && keepalive_allowed(picture.real(), second_screen)
                            && (keepalive_due(
                                last_send.elapsed(),
                                shared.force_next_idr.load(Ordering::SeqCst),
                                picture.real(),
                            ) || (picture.real()
                                && settle::due(last_send, &shared.desktop_key_picture)))
                        {
                            still_virtual(
                                gate.as_mut(),
                                &chosen.device_name,
                                virtual_only::Moment::Frame,
                            )?;
                            resend_last_frame(
                                slot,
                                publisher,
                                frame_number,
                                &mut last_send,
                                &last_frame,
                                (frame_width, frame_height),
                            );
                        }
                        continue;
                    }
                }
                // Release after the GPU copy, before mapping the staging texture.
                // Resize, cast and HDR failures all leave through the same release.
                let staged = stage_and_release(
                    || {
                        let Some(resource) = desktop_resource.as_ref() else {
                            return Ok(None);
                        };
                        let texture = match resource.cast::<ID3D11Texture2D>() {
                            Ok(texture) => texture,
                            Err(error) => {
                                warn!(%error, "Failed to cast IDXGIResource to ID3D11Texture2D");
                                return Ok(None);
                            }
                        };
                        // The acquired image is authoritative if its dimensions
                        // differ from the mode and rotation reported by DXGI.
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        unsafe { texture.GetDesc(&mut desc) };
                        let image = (desc.Width, desc.Height);
                        if image != (tex_width, tex_height) && image.0 != 0 && image.1 != 0 {
                            let upright = rotation.upright(image);
                            warn!(
                                staging = %format_args!("{tex_width}x{tex_height}"),
                                image = %format_args!("{}x{}", image.0, image.1),
                                upright = %format_args!("{}x{}", upright.0, upright.1),
                                ?rotation,
                                "The duplicated image is not the size its mode gave — rebuilding staging resources at its size"
                            );
                            // Commit the new geometry only after the BGRA allocation succeeds.
                            staging_texture = create_staging(&device, image.0, image.1)?;
                            (tex_width, tex_height) = image;
                            (frame_width, frame_height) = upright;
                            row_bytes = (frame_width * 4) as usize;
                            frame_bytes = row_bytes * frame_height as usize;
                            spare = None;
                            published = false;
                            last_frame = Arc::new(frame_buffer(frame_bytes));
                            picture.resized();
                            start_picture.duplicated(Instant::now());
                            if second_screen {
                                super::note_vdd_size(publisher, &chosen.device_name, upright);
                            }
                        }
                        hdr::stage(
                            &mut mapper,
                            &device,
                            &device_context,
                            &texture,
                            &staging_texture,
                        )
                        .map(Some)
                    },
                    || unsafe { dupl.ReleaseFrame() },
                );
                let frame_data =
                    read_back_image(&shared, generation, &mut picture.seen_image, || {
                        let Some(white) = staged? else {
                            return Ok(None);
                        };
                        if last_white != Some(white)
                            && super::capture_is_current(&shared, generation)
                        {
                            *shared.display_monitor.lock() =
                                Some((generation, second_screen, white));
                            last_white = Some(white);
                        }
                        let mut pixel_buf =
                            match spare.take().and_then(|arc| Arc::try_unwrap(arc).ok()) {
                                Some(buf) if buf.len() == frame_bytes + FRAME_PADDING => buf,
                                _ => frame_buffer(frame_bytes),
                            };
                        copy_staging(
                            &device_context,
                            &staging_texture,
                            (tex_width, tex_height),
                            rotation,
                            row_bytes,
                            &mut pixel_buf,
                        )?;
                        if composite_pointer(draws_pointer, place, cursor_visible, cursor.has_shape)
                        {
                            draw_cursor(
                                &mut pixel_buf,
                                frame_width,
                                frame_height,
                                row_bytes,
                                &cursor,
                                cursor_x,
                                cursor_y,
                            );
                        }
                        Ok(Some(Arc::new(pixel_buf)))
                    });
                let frame_data = match frame_data {
                    Ok(frame_data) => frame_data,
                    Err(hdr::ReadError::Surfaces(error)) => {
                        return Ok(ActiveExit::HdrUnavailable(error));
                    }
                    Err(hdr::ReadError::Frame(error)) => {
                        lost_after_acquire = Some(access_lost_or(error)?);
                        continue;
                    }
                };

                'readback: {
                    let Some(data) = frame_data else {
                        break 'readback;
                    };
                    picture.cached();
                    let watching = client_connected(&shared);
                    if idle.on_frame(watching, now) == FrameUse::Publish {
                        let duplicate =
                            watching && published && settle::unchanged(&data, &last_frame);
                        if duplicate {
                            if settle::skip_duplicate(
                                last_send,
                                shared.force_next_idr.load(Ordering::SeqCst),
                                &shared.desktop_key_picture,
                            ) {
                                // Reuse the readback buffer, but still pay this
                                // round's frame budget at the common pace.wait.
                                spare = Some(data);
                                break 'readback;
                            }
                        } else if watching {
                            published = true;
                        }
                        still_virtual(
                            gate.as_mut(),
                            &chosen.device_name,
                            virtual_only::Moment::Frame,
                        )?;
                        if !super::note_frame(publisher, (frame_width, frame_height)) {
                            return Ok(ActiveExit::Stop);
                        }
                        slot.publish(RawFrame {
                            frame_number: *frame_number,
                            timestamp: now,
                            data: Arc::clone(&data),
                            width: frame_width,
                            height: frame_height,
                            cached: duplicate,
                        });
                        last_send = now;
                    } else if super::capture_is_current(&shared, generation) {
                        idle_heartbeat(&shared, crate::clock::host_now_us() / 1000);
                    }
                    // The displaced spare (if any) plus last_frame keep at most
                    // two buffers alive; steady state recycles them.
                    spare = Some(Arc::clone(&last_frame));
                    last_frame = data;
                    last_frame_has_pointer = !draws_pointer;
                }
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                // Desktop unchanged — not an error.
                if !shared.running.load(Ordering::SeqCst)
                    || !crate::supervisor::generation_is_current(generation)
                {
                    info!("Capture loop stopping after timeout on running=false");
                    break;
                }
                // Idle keepalive: a static or blank (freshly-enabled) display produces no new
                // frames, so the encoder would never see a frame to turn into the startup IDR and
                // the iPad would sit on a black screen until it times out. While a client is
                // connected, resend the last captured image so the encoder emits the pending IDR
                // and the stream stays alive. pixel_buf holds the last composited frame (zeroed
                // black before the first real frame, which is still a valid keyframe). A
                // pending keyframe request is answered without waiting for the keepalive.
                if client_connected(&shared)
                    && keepalive_allowed(picture.real(), second_screen)
                    && (keepalive_due(
                        last_send.elapsed(),
                        shared.force_next_idr.load(Ordering::SeqCst),
                        picture.real(),
                    ) || (picture.real()
                        && settle::due(last_send, &shared.desktop_key_picture)))
                {
                    still_virtual(
                        gate.as_mut(),
                        &chosen.device_name,
                        virtual_only::Moment::Frame,
                    )?;
                    resend_last_frame(
                        slot,
                        publisher,
                        frame_number,
                        &mut last_send,
                        &last_frame,
                        (frame_width, frame_height),
                    );
                } else if !client_connected(&shared)
                    && last_send.elapsed() >= Duration::from_secs(2)
                {
                    // Idle throttle: nobody is watching and the desktop is
                    // static — stop spinning at capture rate. 4 Hz polling,
                    // whose nap ends within 50 ms of a client connecting
                    // (registration also restarts the pipeline for
                    // virtual-display targets). The 250 ms naps stay far
                    // under the supervisor's 3 s loop-heartbeat wedge
                    // threshold.
                    nap_unless(
                        Duration::from_millis(250),
                        || {
                            client_connected(&shared)
                                || !super::capture_is_current(&shared, generation)
                        },
                        || idle_heartbeat(&shared, crate::clock::host_now_us() / 1000),
                        std::thread::sleep,
                    );
                }
                continue;
            }
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                // Normal during UAC prompts, the lock screen, mode changes and
                // full-screen transitions. A duplication re-created too early is
                // lost again at once, so the retries back off instead of spinning.
                // Routine while it is back within a second; see `LOSS_QUIET`.
                if e2e_gate {
                    // Virtual-only: the old factory's output is never
                    // duplicated again, nor a picture resent meanwhile. The
                    // display is found, bound and checked afresh.
                    info!(
                        device = %chosen.device_name,
                        "E2E virtual-only capture lost its duplication — opening the display afresh"
                    );
                    return Err(Box::new(Reopen {
                        detail: format!("E2E virtual-only capture lost {}", chosen.device_name),
                    }));
                }
                if !recovery.in_episode() {
                    info!("Desktop duplication access lost — reinitializing");
                }
                let allowed = keepalive_allowed(picture.real(), second_screen);
                let dims = (frame_width, frame_height);
                let call = super::second_screen::driver_call(&shared, generation);
                let moved = target_moved(publisher, &output1, &chosen, &target, false, || {
                    if crate::supervisor::generation_is_current(generation) {
                        keep_picture_alive(
                            slot,
                            publisher,
                            frame_number,
                            &mut last_send,
                            &last_frame,
                            dims,
                            allowed,
                        );
                    }
                });
                drop(call);
                if moved {
                    return Err(moved_away(&chosen));
                }
                // A second screen that shows no picture before this is
                // re-created failed for a passing reason.
                super::second_screen::note_interruption(&shared, generation);
                // Release the lost duplication before asking for a new one:
                // Windows refuses a second duplication of the same output.
                duplication = None;
                drop(mapper.take());
                last_white = None;
                *shared.display_monitor.lock() = None;
                let mut last_code = e.code();
                // Set while the last try was a driver call that did not
                // return in time. The last try decides, as for errors.
                let mut last_stall: Option<Stall> = None;
                while duplication.is_none() {
                    let delay = match recovery.lost(Instant::now()) {
                        LossStep::Retry(delay) => delay,
                        LossStep::GiveUp => {
                            // The stage waits for the driver; it passes.
                            if let Some(stall) = last_stall {
                                return Err(Box::new(stall));
                            }
                            return Err(Box::new(CaptureUnavailable {
                                block: CaptureBlock::from_hresult(last_code.0)
                                    .unwrap_or(CaptureBlock::DisplayChanging),
                                detail: format!(
                                    "desktop duplication not reacquired within {}s (last error {:#010x})",
                                    LOSS_GIVE_UP.as_secs(),
                                    last_code.0 as u32
                                ),
                            }));
                        }
                    };
                    // Keep the iPad's session and last picture alive meanwhile.
                    let deadline = Instant::now() + delay;
                    loop {
                        if !shared.running.load(Ordering::SeqCst)
                            || !crate::supervisor::generation_is_current(generation)
                        {
                            return Ok(ActiveExit::Stop);
                        }
                        warn_if_overdue(&mut recovery);
                        keep_picture_alive(
                            slot,
                            publisher,
                            frame_number,
                            &mut last_send,
                            &last_frame,
                            (frame_width, frame_height),
                            keepalive_allowed(picture.real(), second_screen),
                        );
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
                    }
                    // The picture stays alive while a slow driver answers.
                    let poll = || {
                        if !crate::supervisor::generation_is_current(generation) {
                            return;
                        }
                        warn_if_overdue(&mut recovery);
                        keep_picture_alive(
                            slot,
                            publisher,
                            frame_number,
                            &mut last_send,
                            &last_frame,
                            (frame_width, frame_height),
                            keepalive_allowed(picture.real(), second_screen),
                        );
                    };
                    let call = super::second_screen::driver_call(&shared, generation);
                    let retried = if try_hdr {
                        reopen_mirror(publisher, &chosen, &device, &mut output1, poll)
                    } else {
                        duplicate_output(&output1, &device, false, poll)
                    };
                    drop(call);
                    let retried = match retried {
                        Ok(retried) => {
                            last_stall = None;
                            retried
                        }
                        // Logged; the ladder keeps trying until it gives up.
                        // A stuck driver passes, like a hung device.
                        Err(stall) => {
                            super::second_screen::note_passing_retry_error(&shared, generation);
                            last_stall = Some(stall);
                            continue;
                        }
                    };
                    match retried {
                        Ok((new_duplication, new_mapper)) => {
                            duplication = Some(new_duplication);
                            mapper = new_mapper;
                            picture.recreated(Instant::now());
                            start_picture.duplicated(Instant::now());
                            super::second_screen::note_recovery(
                                &shared,
                                generation,
                                Instant::now(),
                            );
                        }
                        Err(error) if device_lost(&error) => return Err(error.into()),
                        Err(retry_error) => {
                            debug!(error = %retry_error, "DuplicateOutput retry failed");
                            last_code = retry_error.code();
                            if super::recovery::passing_code(last_code.0) {
                                super::second_screen::note_passing_retry_error(&shared, generation);
                            } else {
                                super::second_screen::note_persistent_error(&shared, generation);
                            }
                            // Tell the GUI why while the retries continue.
                            if let Some(block) = CaptureBlock::from_hresult(last_code.0) {
                                super::recovery::note_capture_blocked(publisher, block);
                            }
                            // The output may be gone: look at the whole layout.
                            let allowed = keepalive_allowed(picture.real(), second_screen);
                            let dims = (frame_width, frame_height);
                            let call = super::second_screen::driver_call(&shared, generation);
                            let moved =
                                target_moved(publisher, &output1, &chosen, &target, true, || {
                                    if crate::supervisor::generation_is_current(generation) {
                                        keep_picture_alive(
                                            slot,
                                            publisher,
                                            frame_number,
                                            &mut last_send,
                                            &last_frame,
                                            dims,
                                            allowed,
                                        );
                                    }
                                });
                            drop(call);
                            if moved {
                                return Err(moved_away(&chosen));
                            }
                        }
                    }
                }
                // A second screen's output was re-created by its old object,
                // whose name Windows may have handed to a PC's monitor
                // meanwhile: nothing from it is read unless it is still the
                // virtual display's own.
                still_virtual(
                    gate.as_mut(),
                    &chosen.device_name,
                    virtual_only::Moment::Handoff,
                )?;
                // A resolution/topology change also surfaces as ACCESS_LOST. Re-read the
                // duplication geometry and rebuild the staging texture + CPU buffer if it changed,
                // otherwise CopyResource silently no-ops on a size mismatch and the iPad freezes.
                let new_desc = unsafe { duplication.as_ref().expect("re-created above").GetDesc() };
                let (new_w, new_h) = (new_desc.ModeDesc.Width, new_desc.ModeDesc.Height);
                note_screen_rate(publisher, &new_desc);
                // Turning the screen in Windows' settings may keep the mode's
                // size and change only the rotation; the frames change shape.
                let new_rotation = Rotation::from_dxgi(new_desc.Rotation.0);
                if new_w != 0 && new_h != 0 && ((new_w, new_h) != mode || new_rotation != rotation)
                {
                    info!(
                        old_width = frame_width,
                        old_height = frame_height,
                        new_width = new_w,
                        new_height = new_h,
                        old_rotation = ?rotation,
                        new_rotation = ?new_rotation,
                        "Capture resolution changed — rebuilding staging resources"
                    );
                    (frame_width, frame_height) = (new_w, new_h);
                    mode = (new_w, new_h);
                    rotation = new_rotation;
                    (tex_width, tex_height) = rotation.duplicated((frame_width, frame_height));
                    row_bytes = (frame_width * 4) as usize;
                    frame_bytes = row_bytes * frame_height as usize;
                    spare = None;
                    last_frame = Arc::new(frame_buffer(frame_bytes));
                    picture.resized();
                    start_picture.duplicated(Instant::now());
                    if second_screen {
                        // The size the app shows; nothing else is done.
                        super::note_vdd_size(publisher, &chosen.device_name, (new_w, new_h));
                    }
                    staging_texture = create_staging(&device, tex_width, tex_height)?;
                }
                // A resolution/topology change usually moves the output's
                // desktop rect too — keep the input mapping in sync.
                publish_capture_geometry(&output1, publisher);
                continue;
            }
            Err(e) => {
                error!(error = %e, "AcquireNextFrame failed");
                return Err(e.into());
            }
        }

        // Frame pacing — sleep the remainder of the budget
        let wait = pace.wait(frame_start, Instant::now(), frame_budget);
        if wait.is_zero() {
            debug!(
                over_budget_us = frame_start
                    .elapsed()
                    .saturating_sub(frame_budget)
                    .as_micros(),
                "Frame over budget"
            );
        } else {
            std::thread::sleep(wait);
        }
    }

    Ok(ActiveExit::Stop)
}

/// D3D11CreateDevice under its time limit; see [`crate::stall`].
fn create_device(
    adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
    progress: impl FnMut(),
) -> Result<windows::core::Result<ID3D11Device>, Stall> {
    crate::stall::run(
        Call::D3d11CreateDevice,
        move || {
            let mut device: Option<ID3D11Device> = None;
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )?;
            }
            Ok(device.expect("D3D11CreateDevice succeeded but returned no device"))
        },
        progress,
    )
}

/// DuplicateOutput under its time limit. A duplication that comes back after
/// the limit is released at once on the call's thread: Windows allows one
/// duplication of an output, and the retries need it gone.
fn duplicate_output(
    output: &IDXGIOutput1,
    device: &ID3D11Device,
    try_hdr: bool,
    progress: impl FnMut(),
) -> Result<windows::core::Result<hdr::Capture>, Stall> {
    let (output, device) = (output.clone(), device.clone());
    crate::stall::run(
        Call::DuplicateOutput,
        move || hdr::open(&output, &device, try_hdr),
        progress,
    )
}

/// A live HDR switch invalidates the duplication but can leave GetDesc1 on
/// the old output reporting its previous color space. Refresh the mirror
/// from a new factory on each retry, under the same driver deadline. Never
/// substitute another display or use the old device on a different GPU.
fn reopen_mirror(
    publisher: Publisher,
    chosen: &OutputInfo,
    device: &ID3D11Device,
    output: &mut IDXGIOutput1,
    progress: impl FnMut(),
) -> Result<windows::core::Result<hdr::Capture>, Stall> {
    let (shared, generation) = (publisher.shared.clone(), publisher.generation);
    let (name, adapter_id) = (chosen.device_name.clone(), chosen.adapter_id);
    let device = device.clone();
    let result = crate::stall::run(
        Call::DuplicateOutput,
        move || -> windows::core::Result<_> {
            let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
            let publisher = Publisher::new(&shared, generation);
            let (listed, _) = super::listing::listed(publisher, &factory);
            let fresh: IDXGIOutput1 = listed
                .into_iter()
                .find(|o| o.info.device_name == name && o.info.adapter_id == adapter_id)
                .ok_or(DXGI_ERROR_NOT_FOUND)?
                .output
                .cast()?;
            let capture = hdr::open(&fresh, &device, true)?;
            Ok((fresh, capture))
        },
        progress,
    )?;
    Ok(result.map(|(fresh, capture)| {
        *output = fresh;
        capture
    }))
}

/// Hand the last captured image downstream again, so the encoder emits a
/// frame (and any pending IDR) while the desktop itself delivers none.
fn resend_last_frame(
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
    last_send: &mut Instant,
    last_frame: &Arc<Vec<u8>>,
    (width, height): (u32, u32),
) {
    if !super::note_frame(publisher, (width, height)) {
        return;
    }
    *frame_number += 1;
    let now = Instant::now();
    slot.publish(RawFrame {
        frame_number: *frame_number,
        timestamp: now,
        data: Arc::clone(last_frame),
        width,
        height,
        cached: true,
    });
    *last_send = now;
}

/// Windows won't duplicate `output` from the card this process runs on: see
/// [`super::note_gpu_refused`]. `mirror_card`: `output` is the mirror's
/// screen, captured from the card with this LUID.
fn check_gpu(
    output: &IDXGIOutput1,
    shared: &SharedControl,
    generation: u64,
    mirror_card: Option<crate::gpu_preference::AdapterId>,
) {
    note_gpu_outcome(shared, Outcome::StillUnsupported);
    let Ok(desc) = (unsafe { output.GetDesc() }) else {
        return;
    };
    let screen = utf16_to_string(&desc.DeviceName);
    let facts = crate::gpu_preference::facts();
    // Read from Windows: the stream this refusal is about may be over.
    if super::capture_is_current(shared, generation) {
        super::note_gpu_refused(shared, &screen, facts, mirror_card);
    }
}

/// An adapter's LUID, as the graphics card checks compare it.
fn adapter_id(desc: DXGI_ADAPTER_DESC1) -> crate::gpu_preference::AdapterId {
    (desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart)
}

/// Windows states that block duplication become [`CaptureUnavailable`], which
/// the stage retries; anything else fails the stage as before.
fn blocked_or_error(error: windows::core::Error) -> Box<dyn std::error::Error + Send + Sync> {
    unavailable_or_error(CaptureBlock::from_hresult(error.code().0), error)
}

/// Which builds obey `ETERNAL_E2E_VIRTUAL_ONLY`: the same as obey
/// `ETERNAL_USB_DIRECT`, debug builds and the `usb-direct` feature. Shipped
/// builds never read it.
const E2E_VIRTUAL_ONLY_ALLOWED: bool = cfg!(debug_assertions) || cfg!(feature = "usb-direct");

/// `ETERNAL_E2E_VIRTUAL_ONLY=1`: the remote hardware row's capture opens
/// only the virtual display, and only while it is shown alone, so a test
/// never streams the PC's own screens. Until then there is no picture.
pub(crate) fn e2e_virtual_only() -> bool {
    E2E_VIRTUAL_ONLY_ALLOWED
        && std::env::var("ETERNAL_E2E_VIRTUAL_ONLY").is_ok_and(|value| value == "1")
}

/// Numbers the active captures of the virtual display in this process.
static VIRTUAL_SESSIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The virtual display a capture opened, under [`e2e_virtual_only`] or as
/// a managed second screen, and what tells that it is still that display.
struct VirtualGate {
    display: virtual_only::Path,
    recheck: virtual_only::Recheck,
    /// The LUID of the adapter that listed `output`.
    adapter: u64,
    /// Under [`virtual_only::Recheck::WhenStale`], replaced by a fresh one
    /// whenever it stops being current and the display still passes.
    factory: IDXGIFactory1,
    output: IDXGIOutput,
    /// When a check last read the configuration and passed.
    checked: Option<Instant>,
}

impl VirtualGate {
    fn check(&mut self, moment: virtual_only::Moment) -> Result<(), virtual_only::Refusal> {
        let now = Instant::now();
        let mut current = unsafe { self.factory.IsCurrent() }.as_bool();
        let since = self.checked.map(|at| now.saturating_duration_since(at));
        if !virtual_only::must_recheck(self.recheck, moment, current, since) {
            return Ok(());
        }
        self.checked = None;
        if !current && self.recheck == virtual_only::Recheck::WhenStale {
            // The new factory notices any change from here on; whatever
            // changed before it is in what is read below.
            self.factory =
                unsafe { CreateDXGIFactory1() }.map_err(|_| virtual_only::Refusal::StaleFactory)?;
            current = unsafe { self.factory.IsCurrent() }.as_bool();
        }
        let paths = display_paths();
        let desc = unsafe { self.output.GetDesc() }
            .ok()
            .filter(|desc| desc.AttachedToDesktop.as_bool());
        let name = desc.as_ref().map(|desc| utf16_to_string(&desc.DeviceName));
        let interface = desc
            .as_ref()
            .zip(name.as_deref())
            .and_then(|(desc, name)| monitor_interface(desc, name));
        let adapter = unsafe { self.output.GetParent::<IDXGIAdapter1>() }
            .and_then(|adapter| unsafe { adapter.GetDesc1() })
            .ok();
        let output =
            desc.as_ref()
                .zip(name.as_deref())
                .zip(adapter)
                .map(|((desc, name), adapter)| virtual_only::Output {
                    adapter: luid(adapter_id(adapter)),
                    interface: interface.as_deref(),
                    name,
                    rect: rect_of(desc.DesktopCoordinates),
                });
        let result = virtual_only::still_bound(
            &self.display,
            self.adapter,
            current,
            paths.as_deref(),
            output,
        );
        if result.is_ok() {
            self.checked = Some(now);
        }
        result
    }
}

/// With a `gate`, the frame or duplication about to go ahead at `moment`
/// is refused unless the gate's display is still the one opened.
fn still_virtual(
    gate: Option<&mut VirtualGate>,
    device: &str,
    moment: virtual_only::Moment,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Some(gate) = gate else {
        return Ok(());
    };
    let recheck = gate.recheck;
    gate.check(moment)
        .map_err(|refusal| refused(recheck, moment, device, refusal))
}

/// `device` is not opened, or no more frames of it go out, for `refusal`:
/// see [`virtual_only::after`].
fn refused(
    recheck: virtual_only::Recheck,
    moment: virtual_only::Moment,
    device: &str,
    refusal: virtual_only::Refusal,
) -> Box<dyn std::error::Error + Send + Sync> {
    use virtual_only::{After, Recheck};
    let label = match recheck {
        Recheck::Always => {
            warn!(
                device,
                reason = %refusal,
                "E2E virtual-only capture refused a display that is not the virtual display alone"
            );
            "E2E virtual-only capture"
        }
        Recheck::WhenStale => {
            warn!(
                device,
                reason = %refusal,
                ?moment,
                "The second screen's output is not the virtual display's own — not capturing it"
            );
            "second screen capture"
        }
    };
    // Drop every old handle and enumerate again. No frame passes this gate.
    match (virtual_only::after(recheck, moment, &refusal), recheck) {
        (After::Reopen, _) => Box::new(Reopen {
            detail: format!("{label} rechecking {device}: {refusal}"),
        }),
        (After::Retry, Recheck::Always) => Box::new(CaptureUnavailable {
            block: CaptureBlock::opening(OpenStep::OnlyOutput, DXGI_ERROR_NOT_FOUND.0)
                .expect("DXGI_ERROR_NOT_FOUND is a blocked state"),
            detail: format!("{label} refused {device}: {refusal}"),
        }),
        // Not the primary or any other display meanwhile: the stage waits
        // as for a display change, and the second screen's proof decides
        // whether it falls back to the mirror.
        (After::Retry, Recheck::WhenStale) => Box::new(CaptureUnavailable {
            block: CaptureBlock::DisplayChanging,
            detail: format!("{label} refused {device}: {refusal}"),
        }),
    }
}

/// An adapter LUID as the display configuration gives it.
fn luid((high, low): crate::gpu_preference::AdapterId) -> u64 {
    (u64::from(high as u32) << 32) | u64::from(low)
}

fn rect_of(r: RECT) -> virtual_only::Rect {
    virtual_only::Rect {
        left: r.left,
        top: r.top,
        width: (r.right - r.left).max(0) as u32,
        height: (r.bottom - r.top).max(0) as u32,
    }
}

/// The monitor interface belongs to the display target even when the
/// indirect driver and the DXGI render adapter have different LUIDs.
/// Only follow a live, nonprimary monitor whose GDI and DXGI descriptions
/// agree. A second device under that name is ambiguous.
fn monitor_interface(
    desc: &windows::Win32::Graphics::Dxgi::DXGI_OUTPUT_DESC,
    name: &str,
) -> Option<String> {
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, GetMonitorInfoW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE,
        MONITORINFOEXW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EDD_GET_DEVICE_INTERFACE_NAME, MONITORINFOF_PRIMARY,
    };
    if !desc.AttachedToDesktop.as_bool() || desc.Monitor.0.is_null() {
        return None;
    }
    let mut monitor = MONITORINFOEXW::default();
    monitor.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with MONITORINFO. cbSize covers the
    // whole structure including the device name that Windows fills in.
    if !unsafe { GetMonitorInfoW(desc.Monitor, std::ptr::addr_of_mut!(monitor).cast()) }.as_bool()
        || monitor.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0
        || rect_of(monitor.monitorInfo.rcMonitor) != rect_of(desc.DesktopCoordinates)
        || !utf16_to_string(&monitor.szDevice).eq_ignore_ascii_case(name)
        || !utf16_to_string(&desc.DeviceName).eq_ignore_ascii_case(name)
        || !monitor.szDevice.contains(&0)
    {
        return None;
    }
    let device = windows::core::PCWSTR(monitor.szDevice.as_ptr());
    let read = |index| {
        let mut entry = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: device points to the terminated name above. The writable
        // record is valid for the duration of this synchronous call.
        unsafe { EnumDisplayDevicesW(device, index, &mut entry, EDD_GET_DEVICE_INTERFACE_NAME) }
            .as_bool()
            .then_some(entry)
    };
    let entry = read(0)?;
    if entry.StateFlags & DISPLAY_DEVICE_ACTIVE == 0
        || read(1).is_some()
        || !entry.DeviceID.contains(&0)
    {
        return None;
    }
    Some(utf16_to_string(&entry.DeviceID))
}

fn listed_output<'a>(
    output: &'a OutputInfo,
    interface: Option<&'a str>,
) -> virtual_only::Output<'a> {
    virtual_only::Output {
        adapter: luid(output.adapter_id),
        interface,
        name: &output.device_name,
        rect: virtual_only::Rect {
            left: output.left,
            top: output.top,
            width: output.width,
            height: output.height,
        },
    }
}

/// Every active path of the display configuration, `None` when it can't
/// be read. Every path is kept: one whose name or mode Windows doesn't
/// give could be a clone, and the gate refuses it.
fn display_paths() -> Option<Vec<virtual_only::Path>> {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Graphics::Gdi::DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE;
    let (paths, modes) = crate::vdd_snapshot::display_config(QDC_ONLY_ACTIVE_PATHS)?;
    let value = crate::vdd_snapshot::luid_value;
    Some(
        paths
            .iter()
            .map(|path| {
                // In the virtual-mode layout the low half is the clone group
                // and the high half is the source mode index.
                let raw = unsafe { path.sourceInfo.Anonymous.modeInfoIdx };
                let index = if path.flags & DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE != 0 {
                    raw >> 16
                } else {
                    raw
                };
                let rect = modes
                    .get(index as usize)
                    .filter(|mode| {
                        mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                            && mode.id == path.sourceInfo.id
                            && mode.adapterId == path.sourceInfo.adapterId
                    })
                    .map(|mode| {
                        let source = unsafe { mode.Anonymous.sourceMode };
                        virtual_only::Rect {
                            left: source.position.x,
                            top: source.position.y,
                            width: source.width,
                            height: source.height,
                        }
                    });
                let interface = crate::vdd_snapshot::monitor_path(path);
                virtual_only::Path {
                    source: (value(path.sourceInfo.adapterId), path.sourceInfo.id),
                    target: (value(path.targetInfo.adapterId), path.targetInfo.id),
                    gdi_name: crate::gpu_preference::source_name(path).unwrap_or_default(),
                    rect,
                    virtual_display: crate::vdd_snapshot::is_vdd_monitor(&interface),
                    interface,
                }
            })
            .collect(),
    )
}

/// Enumeration listed no display attached to the desktop. The detection
/// adapter's first output, found by its ordinal from startup, was tried
/// next: it never captured anything in the field, and its error text
/// (DXGI_ERROR_NOT_FOUND, "there is no adapter with the specified ordinal")
/// hid what was wrong.
fn no_output_listed(adapters: u32) -> CaptureUnavailable {
    let (step, detail) = if adapters == 0 {
        (
            OpenStep::Adapter,
            "no graphics adapter is listed".to_string(),
        )
    } else {
        (
            OpenStep::OnlyOutput,
            format!("no display is attached to the desktop ({adapters} graphics adapters listed)"),
        )
    };
    CaptureUnavailable {
        block: CaptureBlock::opening(step, DXGI_ERROR_NOT_FOUND.0)
            .expect("DXGI_ERROR_NOT_FOUND is a blocked state"),
        detail,
    }
}

/// Reopening duplication on a lost device cannot work. Leave these failures
/// to the outer capture stage, which can replace the D3D device itself.
fn device_lost(error: &windows::core::Error) -> bool {
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
        DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    };
    matches!(
        error.code(),
        DXGI_ERROR_DEVICE_HUNG
            | DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// A successful acquire owns exactly one frame, even when a resize or
/// conversion fails. None skips readback after release. Some(0) is a regular
/// BGRA frame, and a positive value is the HDR desktop's SDR white in nits.
fn stage_and_release(
    stage: impl FnOnce() -> Result<Option<u32>, hdr::ReadError>,
    release: impl FnOnce() -> windows::core::Result<()>,
) -> Result<Option<u32>, hdr::ReadError> {
    use hdr::ReadError::{Frame, Surfaces};
    let staged = stage();
    let released = release();
    match (staged, released) {
        // A lost device takes precedence over a secondary ReleaseFrame error.
        (Err(Frame(e) | Surfaces(e)), _) if device_lost(&e) => Err(Frame(e)),
        // A failing release normally wins. If the duplication is already
        // gone, preserve the reason for reopening it (e.g. use BGRA next).
        (_, Err(e)) if e.code() != DXGI_ERROR_ACCESS_LOST => Err(Frame(e)),
        (Err(Surfaces(e)), _) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(Frame(e)),
        (Err(error), _) => Err(error),
        (Ok(_), Err(e)) => Err(Frame(e)),
        (Ok(staged), Ok(())) => Ok(staged),
    }
}

/// `error` when it is DXGI_ERROR_ACCESS_LOST, for the loop's handler;
/// anything else ends the capture loop, as before.
fn access_lost_or(
    error: windows::core::Error,
) -> Result<windows::core::Error, Box<dyn std::error::Error + Send + Sync>> {
    if error.code() == DXGI_ERROR_ACCESS_LOST {
        Ok(error)
    } else {
        Err(error.into())
    }
}

/// After ACCESS_LOST: whether the stage should open the target afresh,
/// because it now resolves to another output or adapter than `chosen` (see
/// [`super::target_moved`]). The duplicated output's own description is
/// asked first, and the outputs are listed (a new factory and every adapter)
/// only when it is off the desktop or renamed, while capture runs on the
/// primary for a missing display, or when `list` asks after a failed
/// re-creation. Both run under the stall limits while `progress` keeps the
/// picture alive; one that does not return in time counts as no move, and
/// the re-creation goes on. An output seen off the desktop or renamed, or a
/// listing without it as it was, is a detach for a second screen's proof
/// (see [`super::second_screen::note_detached`]).
fn target_moved(
    publisher: Publisher,
    output: &IDXGIOutput1,
    chosen: &OutputInfo,
    target: &CaptureTarget,
    list: bool,
    mut progress: impl FnMut(),
) -> bool {
    let fallback = matches!(target, CaptureTarget::Output(name) if *name != chosen.device_name);
    if !list && !fallback {
        let (output, name) = (output.clone(), chosen.device_name.clone());
        let same = crate::stall::run(
            Call::ListOutputs,
            move || {
                unsafe { output.GetDesc() }.is_ok_and(|desc| {
                    desc.AttachedToDesktop.as_bool() && utf16_to_string(&desc.DeviceName) == name
                })
            },
            &mut progress,
        );
        if same.unwrap_or(true) {
            return false;
        }
        super::second_screen::note_detached(publisher);
    }
    let (shared, generation) = (publisher.shared.clone(), publisher.generation);
    let (target, chosen) = (target.clone(), chosen.clone());
    let started = Instant::now();
    let moved = crate::stall::run(
        Call::ListOutputs,
        move || {
            let publisher = Publisher::new(&shared, generation);
            let outputs = super::listing::outputs_for(publisher);
            super::target_moved(&outputs, &target, &chosen)
        },
        progress,
    )
    .unwrap_or(false);
    info!(
        took_ms = started.elapsed().as_millis() as u64,
        moved, "Listed the display outputs after a lost duplication"
    );
    moved
}

/// [`Reopen`] for a target that moved off `chosen`.
fn moved_away(chosen: &OutputInfo) -> Box<dyn std::error::Error + Send + Sync> {
    info!(
        device = %chosen.device_name,
        "The display layout changed — opening the display to capture again"
    );
    Box::new(Reopen {
        detail: format!(
            "the display layout changed while capturing {}",
            chosen.device_name
        ),
    })
}

/// While the duplication is away: resends the last picture when the viewer
/// would otherwise go without one (see [`recovery_poll`]), if `allowed`.
fn keep_picture_alive(
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
    last_send: &mut Instant,
    last_frame: &Arc<Vec<u8>>,
    dims: (u32, u32),
    allowed: bool,
) {
    let now_ms = crate::clock::host_now_us() / 1000;
    if recovery_poll(publisher.shared, now_ms, last_send.elapsed()) && allowed {
        resend_last_frame(slot, publisher, frame_number, last_send, last_frame, dims);
    }
}

/// Logs, once per loss, that the duplication is not back within a second.
fn warn_if_overdue(recovery: &mut LossRecovery) {
    if recovery.overdue(Instant::now()) {
        warn!("Desktop duplication not back within a second — still retrying");
    }
}

fn unavailable_or_error(
    block: Option<CaptureBlock>,
    error: windows::core::Error,
) -> Box<dyn std::error::Error + Send + Sync> {
    match block {
        Some(block) => Box::new(CaptureUnavailable {
            block,
            detail: error.to_string(),
        }),
        None => Box::new(error),
    }
}

/// A refresh rate as Windows gives it, such as 59940/1000, to the nearest
/// whole number; 0 for none.
fn whole_hz(numerator: u32, denominator: u32) -> u32 {
    let half = u64::from(denominator) / 2;
    (u64::from(numerator) + half)
        .checked_div(denominator.into())
        .map_or(0, |hz| hz.min(1000) as u32)
}

/// How many pictures a second the captured screen shows, 0 if Windows doesn't
/// say. Smoother doesn't plan for more.
fn note_screen_rate(publisher: Publisher, duplication: &DXGI_OUTDUPL_DESC) -> u32 {
    let rate = duplication.ModeDesc.RefreshRate;
    let hz = whole_hz(rate.Numerator, rate.Denominator);
    publisher.publish(|_| publisher.shared.picture.lock().screen_shows(hz));
    hz
}

/// Build the BGRA staging-texture descriptor for CPU readback at the given dimensions. Factored
/// out so the capture loop can recreate it after a mid-stream resolution change.
/// Push the captured output's desktop-space rect into shared state so the
/// input relay maps the client's normalized touches onto the right monitor.
fn publish_capture_geometry(output: &IDXGIOutput1, publisher: Publisher) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    if let Ok(desc) = unsafe { output.GetDesc() } {
        // The output keeps the place it had when DXGI listed it. Windows
        // knows where the monitor stands now.
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let r = if unsafe { GetMonitorInfoW(desc.Monitor, &mut info) }.as_bool() {
            info.rcMonitor
        } else {
            desc.DesktopCoordinates
        };
        let geometry = crate::input::CaptureGeometry {
            left: r.left,
            top: r.top,
            width: (r.right - r.left).max(1) as u32,
            height: (r.bottom - r.top).max(1) as u32,
        };
        let mut current = publisher.shared.capture_geometry.lock();
        publisher.publish(|_| *current = Some(geometry));
    }
}

/// The picture `output` shows, read through GDI, as `width`x`height` BGRA
/// rows in a [`frame_buffer`]: for a duplication that gives no image (see
/// [`StartPicture`]). The pointer is not in it. GDI reads the desktop
/// upright, as capture's frames are on a screen turned in Windows' settings
/// (see [`Rotation`]). None if the desktop rect isn't that size (the screen
/// was resized or turned since), if GDI can't read it (no interactive
/// desktop), or if it read only black, as on the secure desktop: the
/// duplication's own image is waited for then.
fn read_screen_gdi(output: &IDXGIOutput1, (width, height): (u32, u32)) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
    };
    let rect = unsafe { output.GetDesc() }.ok()?.DesktopCoordinates;
    if (rect.right - rect.left, rect.bottom - rect.top) != (width as i32, height as i32) {
        return None;
    }
    let row_bytes = width as usize * 4;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative: top-down rows, as capture's.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(screen);
        let mut bits = std::ptr::null_mut();
        let pixels = match CreateDIBSection(memory, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => {
                let previous = SelectObject(memory, bitmap);
                let copied = BitBlt(
                    memory,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    screen,
                    rect.left,
                    rect.top,
                    SRCCOPY,
                )
                .is_ok();
                let _ = GdiFlush();
                let pixels = copied
                    .then(|| {
                        let mut buf = frame_buffer(row_bytes * height as usize);
                        std::ptr::copy_nonoverlapping(
                            bits as *const u8,
                            buf.as_mut_ptr(),
                            row_bytes * height as usize,
                        );
                        // GDI leaves the alpha byte 0; Desktop Duplication's is opaque.
                        let (pixels, _) = buf[..row_bytes * height as usize].as_chunks_mut::<4>();
                        let mut lit = false;
                        for pixel in pixels {
                            lit |= pixel[..3] != [0, 0, 0];
                            pixel[3] = 255;
                        }
                        lit.then_some(buf)
                    })
                    .flatten();
                SelectObject(memory, previous);
                let _ = DeleteObject(bitmap);
                pixels
            }
            Ok(bitmap) => {
                let _ = DeleteObject(bitmap);
                None
            }
            Err(_) => None,
        };
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        pixels
    }
}

/// Reads the staging texture's image, `size` as duplicated, into `buf`
/// upright ([`super::rotation::copy_upright`]): row by row when it is
/// upright already, as before (the texture's pitch may differ from
/// `row_bytes`, the upright rows').
fn copy_staging(
    device_context: &ID3D11DeviceContext,
    staging_texture: &ID3D11Texture2D,
    size: (u32, u32),
    rotation: Rotation,
    row_bytes: usize,
    buf: &mut [u8],
) -> windows::core::Result<()> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        device_context.Map(staging_texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    }
    let src_pitch = mapped.RowPitch as usize;
    // An address, so that the threads that turn a large image can share it.
    let src = mapped.pData as usize;
    let (width, height) = (size.0 as usize, size.1 as usize);
    // One row at a time: the padding the pitch may leave after a row's
    // pixels need not be initialized, so no slice spans it.
    let source_row = |row: usize| {
        assert!(row < height);
        // SAFETY: a mapped staging texture of `size` holds `height` rows of
        // `width` BGRA pixels, `RowPitch` apart, until the Unmap.
        unsafe { std::slice::from_raw_parts((src + row * src_pitch) as *const u8, width * 4) }
    };
    super::rotation::copy_upright(rotation, source_row, size, buf, row_bytes);
    unsafe {
        device_context.Unmap(staging_texture, 0);
    }
    Ok(())
}

fn create_staging(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> windows::core::Result<ID3D11Texture2D> {
    let mut texture = None;
    unsafe {
        device.CreateTexture2D(&make_staging_desc(width, height), None, Some(&mut texture))?;
    }
    texture.ok_or_else(|| windows::Win32::Foundation::E_UNEXPECTED.into())
}

fn make_staging_desc(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: Default::default(),
    }
}

/// Query the actual number of dirty rectangles from DXGI for this frame.
fn get_dirty_rect_count(
    duplication: &IDXGIOutputDuplication,
    frame_info: &DXGI_OUTDUPL_FRAME_INFO,
    buf: &mut Vec<RECT>,
) -> usize {
    let meta_size = frame_info.TotalMetadataBufferSize as usize;
    if meta_size == 0 {
        return 0;
    }

    let rect_capacity = meta_size / std::mem::size_of::<RECT>();
    buf.resize(rect_capacity.max(1), RECT::default());

    let mut actual_size = 0u32;
    match unsafe {
        duplication.GetFrameDirtyRects(
            (buf.len() * std::mem::size_of::<RECT>()) as u32,
            buf.as_mut_ptr(),
            &mut actual_size,
        )
    } {
        Ok(()) => actual_size as usize / std::mem::size_of::<RECT>(),
        Err(_) => 0,
    }
}

use super::pointer::{
    SHAPE_COLOR as DXGI_POINTER_SHAPE_COLOR, SHAPE_MASKED_COLOR as DXGI_POINTER_SHAPE_MASKED_COLOR,
    SHAPE_MONOCHROME as DXGI_POINTER_SHAPE_MONOCHROME,
};

/// Caches the latest mouse-cursor shape from DXGI Desktop Duplication. The shape only
/// arrives when it changes, so it's kept across frames and composited at the per-frame
/// pointer position.
#[derive(Default)]
struct CursorState {
    shape: Vec<u8>,
    shape_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    hot: (u32, u32),
    has_shape: bool,
}

impl CursorState {
    /// The pointer image's size in pixels, once there is one. A monochrome
    /// shape's buffer stacks two masks.
    fn size(&self) -> Option<(u32, u32)> {
        self.has_shape.then_some(match self.shape_type {
            DXGI_POINTER_SHAPE_MONOCHROME => (self.width, self.height / 2),
            _ => (self.width, self.height),
        })
    }

    /// Fetch the current pointer shape. Must be called while a frame is acquired
    /// (before `ReleaseFrame`). On failure the previous shape is kept and
    /// this returns false.
    fn update_shape(&mut self, duplication: &IDXGIOutputDuplication, buffer_size: u32) -> bool {
        self.shape.resize(buffer_size as usize, 0);
        let mut required = 0u32;
        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        match unsafe {
            duplication.GetFramePointerShape(
                buffer_size,
                self.shape.as_mut_ptr() as *mut core::ffi::c_void,
                &mut required,
                &mut info,
            )
        } {
            Ok(()) => {
                self.shape_type = info.Type;
                self.width = info.Width;
                self.height = info.Height;
                self.pitch = info.Pitch;
                self.hot = (info.HotSpot.x.max(0) as u32, info.HotSpot.y.max(0) as u32);
                self.has_shape = true;
                true
            }
            Err(e) => {
                warn!(error = %e, "GetFramePointerShape failed — cursor shape not updated");
                false
            }
        }
    }
}

/// Composite the cached cursor into a BGRA frame at top-left `(px, py)` (this output's
/// pixel space). Handles the three DXGI pointer shape types; out-of-bounds pixels are
/// clipped.
fn draw_cursor(
    buf: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    row_bytes: usize,
    cursor: &CursorState,
    px: i32,
    py: i32,
) {
    match cursor.shape_type {
        DXGI_POINTER_SHAPE_COLOR => {
            draw_color_cursor(buf, frame_w, frame_h, row_bytes, cursor, px, py, false)
        }
        DXGI_POINTER_SHAPE_MASKED_COLOR => {
            draw_color_cursor(buf, frame_w, frame_h, row_bytes, cursor, px, py, true)
        }
        DXGI_POINTER_SHAPE_MONOCHROME => {
            draw_monochrome_cursor(buf, frame_w, frame_h, row_bytes, cursor, px, py)
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_color_cursor(
    buf: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    row_bytes: usize,
    cursor: &CursorState,
    px: i32,
    py: i32,
    masked: bool,
) {
    let pitch = cursor.pitch as usize;
    for row in 0..cursor.height {
        let sy = py + row as i32;
        if sy < 0 || sy >= frame_h as i32 {
            continue;
        }
        for col in 0..cursor.width {
            let sx = px + col as i32;
            if sx < 0 || sx >= frame_w as i32 {
                continue;
            }
            let src = row as usize * pitch + col as usize * 4;
            if src + 4 > cursor.shape.len() {
                continue;
            }
            let (b, g, r, a) = (
                cursor.shape[src],
                cursor.shape[src + 1],
                cursor.shape[src + 2],
                cursor.shape[src + 3],
            );
            let dst = sy as usize * row_bytes + sx as usize * 4;
            if dst + 4 > buf.len() {
                continue;
            }
            if masked {
                // MASKED_COLOR: alpha 0 = opaque pixel; alpha 0xFF = XOR with screen.
                if a == 0 {
                    buf[dst] = b;
                    buf[dst + 1] = g;
                    buf[dst + 2] = r;
                } else {
                    buf[dst] ^= b;
                    buf[dst + 1] ^= g;
                    buf[dst + 2] ^= r;
                }
            } else {
                // COLOR: straight alpha blend over the screen.
                let af = a as u32;
                let inv = 255 - af;
                buf[dst] = ((b as u32 * af + buf[dst] as u32 * inv) / 255) as u8;
                buf[dst + 1] = ((g as u32 * af + buf[dst + 1] as u32 * inv) / 255) as u8;
                buf[dst + 2] = ((r as u32 * af + buf[dst + 2] as u32 * inv) / 255) as u8;
            }
        }
    }
}

fn draw_monochrome_cursor(
    buf: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    row_bytes: usize,
    cursor: &CursorState,
    px: i32,
    py: i32,
) {
    // Monochrome shapes pack an AND mask (top half) and an XOR mask (bottom half),
    // 1 bit per pixel. The real cursor height is half the reported buffer height.
    let pitch = cursor.pitch as usize;
    let cur_h = cursor.height / 2;
    for row in 0..cur_h {
        let sy = py + row as i32;
        if sy < 0 || sy >= frame_h as i32 {
            continue;
        }
        for col in 0..cursor.width {
            let sx = px + col as i32;
            if sx < 0 || sx >= frame_w as i32 {
                continue;
            }
            let byte = col as usize / 8;
            let bit = 7u8 - (col % 8) as u8;
            let and_idx = row as usize * pitch + byte;
            let xor_idx = (row + cur_h) as usize * pitch + byte;
            if xor_idx >= cursor.shape.len() {
                continue;
            }
            let and_bit = (cursor.shape[and_idx] >> bit) & 1;
            let xor_bit = (cursor.shape[xor_idx] >> bit) & 1;
            let dst = sy as usize * row_bytes + sx as usize * 4;
            if dst + 4 > buf.len() {
                continue;
            }
            match (and_bit, xor_bit) {
                (0, 0) => {
                    // Opaque black.
                    buf[dst] = 0;
                    buf[dst + 1] = 0;
                    buf[dst + 2] = 0;
                }
                (0, 1) => {
                    // Opaque white.
                    buf[dst] = 255;
                    buf[dst + 1] = 255;
                    buf[dst + 2] = 255;
                }
                (1, 0) => {} // Transparent — leave the screen pixel.
                _ => {
                    // (1, 1): invert the screen pixel.
                    buf[dst] = !buf[dst];
                    buf[dst + 1] = !buf[dst + 1];
                    buf[dst + 2] = !buf[dst + 2];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_virtual_only_gate_reopens_a_stale_factory_without_accepting_a_mismatch() {
        use virtual_only::{Moment, Recheck, Refusal};
        for moment in [Moment::BeforeOpen, Moment::Handoff, Moment::Frame] {
            let refused = |reason| refused(Recheck::Always, moment, "test", reason);
            assert!(refused(Refusal::StaleFactory).is::<Reopen>());
            for reason in [
                Refusal::Mismatched,
                Refusal::Cloned,
                Refusal::NotReconciled,
                Refusal::Primary,
            ] {
                let error = refused(reason);
                let unavailable = error.downcast_ref::<CaptureUnavailable>().unwrap();
                assert_ne!(unavailable.block, CaptureBlock::DisplayChanging);
            }
        }
    }

    #[test]
    fn a_second_screen_that_is_not_the_virtual_display_is_waited_for_then_reopened() {
        use virtual_only::{Moment, Recheck, Refusal};
        for reason in [
            Refusal::NotListed,
            Refusal::Mismatched,
            Refusal::NotReconciled,
            Refusal::Unreadable,
        ] {
            let error = refused(Recheck::WhenStale, Moment::BeforeOpen, "test", reason);
            let unavailable = error.downcast_ref::<CaptureUnavailable>().unwrap();
            assert_eq!(unavailable.block, CaptureBlock::DisplayChanging);
            assert!(!unavailable.detail.contains("E2E"));
            assert!(super::super::recovery::passing_error(error.as_ref()));
        }
        for moment in [Moment::Handoff, Moment::Frame] {
            for reason in [Refusal::Changed, Refusal::StaleFactory, Refusal::Cloned] {
                let error = refused(Recheck::WhenStale, moment, "test", reason);
                assert!(error.is::<Reopen>());
                assert!(!error.to_string().contains("E2E"));
            }
        }
    }

    /// Where a lookup by name fell back to the primary, the second screen's
    /// binding opens nothing: it never stands in for the virtual display.
    #[test]
    fn a_second_screen_whose_name_is_gone_is_never_captured_from_the_primary() {
        let virtual_screen = CaptureTarget::VirtualExtended;
        let name = CaptureTarget::Output(r"\\.\DISPLAY2".into());
        assert!(managed_screen(&virtual_screen, &name));
        assert!(!managed_screen(
            &virtual_screen,
            &CaptureTarget::PrimaryAuto
        ));
        assert!(!managed_screen(&name, &name));
        let info = |name: &str, left, is_primary, adapter_id| OutputInfo {
            adapter_index: 0,
            output_index: 0,
            device_name: name.into(),
            width: 2560,
            height: 1440,
            left,
            top: 0,
            is_primary,
            adapter_name: String::new(),
            adapter_id,
        };
        // mainpc: the PC's panel and the virtual display both on the GPU.
        let panel = info(r"\\.\DISPLAY1", 0, true, (1, 0xe5f0));
        let path = virtual_only::Path {
            source: (0x2_0000_1234, 0),
            target: (0x2_0000_1234, 256),
            gdi_name: r"\\.\DISPLAY2".into(),
            interface: "DISPLAY#MTT1337#1".into(),
            rect: Some(virtual_only::Rect {
                left: 2560,
                top: 0,
                width: 2560,
                height: 1440,
            }),
            virtual_display: true,
        };
        let target = CaptureTarget::Output(path.gdi_name.clone());
        let listed = std::slice::from_ref(&panel);
        assert_eq!(resolve_target(listed, &target), Some(0));
        let candidates = [listed_output(&panel, None)];
        assert_eq!(
            virtual_only::bind(&path, &candidates),
            Err(virtual_only::Refusal::NotListed)
        );
        // The panel renamed to the virtual display's name, as Windows may.
        let renamed = info(r"\\.\DISPLAY2", 0, true, (1, 0xe5f0));
        let listed = std::slice::from_ref(&renamed);
        assert_eq!(resolve_target(listed, &target), Some(0));
        for interface in [None, Some("DISPLAY#panel#0")] {
            let candidates = [listed_output(&renamed, interface)];
            assert_eq!(
                virtual_only::bind(&path, &candidates),
                Err(virtual_only::Refusal::Mismatched)
            );
        }
        // Its own output, rendered on the GPU, is bound.
        let own = info(r"\\.\DISPLAY2", 2560, false, (1, 0xe5f0));
        let candidates = [
            listed_output(&panel, None),
            listed_output(&own, Some("display#mtt1337#1")),
        ];
        assert_eq!(virtual_only::bind(&path, &candidates), Ok(1));
    }

    #[test]
    fn the_virtual_only_gate_compares_luids_as_the_display_configuration_gives_them() {
        use windows::Win32::Foundation::LUID;
        for (high, low) in [(0, 0xd2c1), (1, 0xe5f0), (-1, u32::MAX), (i32::MIN, 7)] {
            let config = crate::vdd_snapshot::luid_value(LUID {
                LowPart: low,
                HighPart: high,
            });
            assert_eq!(luid((high, low)), config);
        }
        let output = OutputInfo {
            adapter_index: 0,
            output_index: 1,
            device_name: r"\\.\DISPLAY2".into(),
            width: 2420,
            height: 1668,
            left: 2560,
            top: 0,
            is_primary: false,
            adapter_name: String::new(),
            adapter_id: (2, 0x1234),
        };
        let listed = listed_output(&output, Some("DISPLAY#MTT1337#1"));
        assert_eq!(listed.adapter, 0x2_0000_1234);
        assert_eq!(listed.name, r"\\.\DISPLAY2");
        assert_eq!(
            listed.rect,
            rect_of(RECT {
                left: 2560,
                top: 0,
                right: 4980,
                bottom: 1668,
            })
        );
    }

    #[test]
    fn hdr_allocation_failure_reopens_once_and_idle_allows_a_new_attempt() {
        let mut attempts = Vec::new();
        capture_until_stop(|allow_hdr| {
            attempts.push(allow_hdr);
            Ok(match attempts.len() {
                1 => ActiveExit::HdrUnavailable(windows::Win32::Foundation::E_OUTOFMEMORY.into()),
                2 => ActiveExit::Idle,
                _ => ActiveExit::Stop,
            })
        })
        .unwrap();
        assert_eq!(attempts, [true, false, true]);
    }

    #[test]
    fn standard_capture_failure_does_not_loop_back_to_hdr() {
        let mut attempts = Vec::new();
        let error = capture_until_stop(|allow_hdr| {
            attempts.push(allow_hdr);
            assert!(attempts.len() <= 2);
            if allow_hdr {
                return Ok(ActiveExit::HdrUnavailable(
                    windows::Win32::Foundation::E_OUTOFMEMORY.into(),
                ));
            }
            Err("standard duplication failed".into())
        })
        .unwrap_err();
        assert_eq!(attempts, [true, false]);
        assert_eq!(error.to_string(), "standard duplication failed");
    }

    #[test]
    fn staging_releases_even_on_a_missing_frame_or_failed_resize() {
        use hdr::ReadError::Frame;
        use windows::Win32::Foundation::E_OUTOFMEMORY;
        for staged in [
            Ok(Some(0)),
            Ok(Some(180)),
            Ok(None),
            Err(Frame(E_OUTOFMEMORY.into())),
        ] {
            let mut releases = 0;
            let expected = staged.as_ref().ok().copied();
            let result = stage_and_release(
                || staged,
                || {
                    releases += 1;
                    Ok(())
                },
            );
            assert_eq!(releases, 1);
            match result {
                Ok(copied) => assert_eq!(Some(copied), expected),
                Err(Frame(e)) => {
                    assert_eq!(expected, None);
                    assert_eq!(e.code(), E_OUTOFMEMORY);
                }
                Err(_) => panic!("the shared BGRA texture is required for both paths"),
            }
        }
    }

    #[test]
    fn only_an_optional_surface_failure_reopens_in_bgra() {
        use hdr::ReadError::{Frame, Surfaces};
        use windows::Win32::Foundation::{E_FAIL, E_OUTOFMEMORY};
        for release in [Ok(()), Err(DXGI_ERROR_ACCESS_LOST.into())] {
            let result = stage_and_release(|| Err(Surfaces(E_OUTOFMEMORY.into())), || release);
            assert!(matches!(result, Err(Surfaces(e)) if e.code() == E_OUTOFMEMORY));
        }
        let result = stage_and_release(
            || Err(Surfaces(E_OUTOFMEMORY.into())),
            || Err(E_FAIL.into()),
        );
        assert!(matches!(result, Err(Frame(e)) if e.code() == E_FAIL));
        for staged in [Ok(Some(180)), Err(Surfaces(DXGI_ERROR_ACCESS_LOST.into()))] {
            let result = stage_and_release(|| staged, || Err(DXGI_ERROR_ACCESS_LOST.into()));
            assert!(matches!(result, Err(Frame(e)) if e.code() == DXGI_ERROR_ACCESS_LOST));
        }
    }

    #[test]
    fn a_lost_device_is_not_retried_on_the_same_device() {
        use hdr::ReadError::{Frame, Surfaces};
        use windows::Win32::Foundation::E_OUTOFMEMORY;
        use windows::Win32::Graphics::Dxgi::{
            DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
            DXGI_ERROR_DRIVER_INTERNAL_ERROR,
        };
        for code in [
            DXGI_ERROR_DEVICE_HUNG,
            DXGI_ERROR_DEVICE_REMOVED,
            DXGI_ERROR_DEVICE_RESET,
            DXGI_ERROR_DRIVER_INTERNAL_ERROR,
        ] {
            for (stage, release) in [
                (
                    Err(Surfaces(code.into())),
                    Err(DXGI_ERROR_ACCESS_LOST.into()),
                ),
                (Err(Frame(code.into())), Ok(())),
                (Err(Surfaces(E_OUTOFMEMORY.into())), Err(code.into())),
                (Ok(Some(0)), Err(code.into())),
            ] {
                let mut releases = 0;
                let result = stage_and_release(
                    || stage,
                    || {
                        releases += 1;
                        release
                    },
                );
                assert_eq!(releases, 1);
                let Err(Frame(error)) = result else {
                    panic!("losing the device must restart the outer capture stage")
                };
                assert_eq!(error.code(), code);
                assert!(access_lost_or(error).is_err());
            }
        }
    }

    #[test]
    fn smoother_learns_how_many_pictures_the_captured_screen_shows() {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL;
        let shared = SharedControl::new(0, 15_000_000);
        shared.target_fps.store(120, Ordering::SeqCst);
        let smoother = crate::picture::Picture::Smoother;
        shared.picture.lock().choose(Some(smoother));
        for (numerator, denominator, hz, fps) in [
            (59_940, 1000, 60, 60),
            (144_000, 1001, 144, 120),
            (75, 1, 75, 75),
            (0, 0, 0, 120),
        ] {
            let mut duplication = DXGI_OUTDUPL_DESC::default();
            duplication.ModeDesc.RefreshRate = DXGI_RATIONAL {
                Numerator: numerator,
                Denominator: denominator,
            };
            let noted = note_screen_rate(Publisher::live(&shared), &duplication);
            assert_eq!((noted, shared.host_fps()), (hz, fps));
        }
    }

    /// Native: GDI reads the primary display at its own size, as opaque BGRA
    /// in a capture buffer, and nothing at another size or turned on its
    /// side. Needs an interactive desktop that isn't all black; skips with no
    /// output listed (a non-interactive SSH session).
    /// `cargo test -p eternal-host --lib the_screen_is_read_through_gdi -- --ignored --nocapture`
    #[test]
    #[ignore = "native: needs an interactive Windows desktop"]
    fn the_screen_is_read_through_gdi_only_at_its_own_size() {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.expect("DXGI factory");
        let shared = SharedControl::new(0, 8_000_000);
        let (listed, _) = super::super::listing::listed(Publisher::live(&shared), &factory);
        let Some(primary) = listed.into_iter().find(|listed| listed.info.is_primary) else {
            eprintln!("skipping: no display output is listed in this session");
            return;
        };
        let output: IDXGIOutput1 = primary.output.cast().expect("IDXGIOutput1");
        let (width, height) = (primary.info.width, primary.info.height);
        let pixels =
            read_screen_gdi(&output, (width, height)).expect("the desktop read through GDI");
        let picture_bytes = (width * height * 4) as usize;
        assert_eq!(pixels.len(), picture_bytes + FRAME_PADDING);
        let (read, _) = pixels[..picture_bytes].as_chunks::<4>();
        assert!(read.iter().all(|pixel| pixel[3] == 255), "not opaque");
        assert!(read.iter().any(|pixel| pixel[..3] != [0, 0, 0]));
        assert!(
            read_screen_gdi(&output, (width + 1, height)).is_none(),
            "another size was read"
        );
        if width != height {
            assert!(
                read_screen_gdi(&output, (height, width)).is_none(),
                "the turned size was read"
            );
        }
        eprintln!("read {width}x{height} through GDI");
    }

    /// `pixels`, `width`x`height` BGRA rows, as a top-down 32-bit BMP.
    fn write_bmp(path: &std::path::Path, (width, height): (u32, u32), pixels: &[u8]) {
        let image = (width * height * 4) as usize;
        let mut file = Vec::with_capacity(54 + image);
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&(54 + image as u32).to_le_bytes());
        file.extend_from_slice(&[0; 4]);
        file.extend_from_slice(&54u32.to_le_bytes());
        file.extend_from_slice(&40u32.to_le_bytes());
        file.extend_from_slice(&(width as i32).to_le_bytes());
        file.extend_from_slice(&(-(height as i32)).to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&32u16.to_le_bytes());
        file.extend_from_slice(&[0; 24]);
        file.extend_from_slice(&pixels[..image]);
        std::fs::write(path, file).expect("write the picture");
    }

    /// The share of pixels of the same colour in two BGRA pictures, `a_size`
    /// and `b_size` with rows of their own width, where they overlap from
    /// their top-left corners.
    fn matching_share(a: &[u8], a_size: (u32, u32), b: &[u8], b_size: (u32, u32)) -> f64 {
        let width = a_size.0.min(b_size.0) as usize;
        let height = a_size.1.min(b_size.1) as usize;
        let same: usize = (0..height)
            .map(|y| {
                let (ours, _) = a[y * a_size.0 as usize * 4..][..width * 4].as_chunks::<4>();
                let (theirs, _) = b[y * b_size.0 as usize * 4..][..width * 4].as_chunks::<4>();
                ours.iter()
                    .zip(theirs)
                    .filter(|(p, q)| p[..3] == q[..3])
                    .count()
            })
            .sum();
        same as f64 / (width * height).max(1) as f64
    }

    /// Native: each screen, as turned in Windows' display settings, reads
    /// back upright. The staging texture takes the acquired image's size, as
    /// capture's does; turned by the duplication's rotation the picture is
    /// the desktop rect's size and matches what GDI shows of it (most of it:
    /// the pointer and anything that moved in between differ), clearly
    /// better than turned any of the other three ways. Prints what Windows
    /// reports for each and how well each turn matches, and with
    /// `ETERNAL_ROTATION_DUMP` set to a folder, saves both pictures there as
    /// BMPs to look at. `ETERNAL_ROTATION_ONLY` names the one display to
    /// check. At least one display must be compared; the test skips only when
    /// none is listed (no interactive desktop) and no display is named.
    /// Something must change on the screen for Desktop Duplication to give an
    /// image, and it must not look the same turned (`Pattern-Window.ps1`).
    /// `cargo test -p eternal-host --lib every_screen_is_read_back_upright -- --ignored --nocapture`
    #[test]
    #[ignore = "native: needs an interactive Windows desktop"]
    fn every_screen_is_read_back_upright() {
        use windows::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        // The right turn matches at least this much better than any other:
        // an animated wallpaper costs the right one about a tenth, and a
        // wrong one matched under a third (November 2026).
        const CLEAR_MARGIN: f64 = 0.25;
        const TURNS: [Rotation; 4] = [
            Rotation::Identity,
            Rotation::Rotate90,
            Rotation::Rotate180,
            Rotation::Rotate270,
        ];
        // Desktop coordinates in pixels, as the app (per-monitor aware) sees them.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let only = std::env::var("ETERNAL_ROTATION_ONLY").ok();
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.expect("DXGI factory");
        let shared = SharedControl::new(0, 8_000_000);
        let (listed, _) = super::super::listing::listed(Publisher::live(&shared), &factory);
        if listed.is_empty() && only.is_none() {
            eprintln!("skipping: no display output is listed in this session");
            return;
        }
        let dump = std::env::var_os("ETERNAL_ROTATION_DUMP").map(std::path::PathBuf::from);
        let mut compared = 0;
        for listed in listed {
            if only
                .as_ref()
                .is_some_and(|only| !listed.info.device_name.eq_ignore_ascii_case(only))
            {
                continue;
            }
            let name = listed.info.device_name.replace(['\\', '.'], "");
            let device = create_device(listed.adapter.clone(), || {})
                .unwrap()
                .expect("a device on the screen's card");
            let context = unsafe { device.GetImmediateContext() }.unwrap();
            let output: IDXGIOutput1 = listed.output.cast().expect("IDXGIOutput1");
            let Ok(Ok((duplication, _))) = duplicate_output(&output, &device, false, || {}) else {
                eprintln!("{name}: not duplicated here (another session or card); skipped");
                continue;
            };
            let desc = unsafe { duplication.GetDesc() };
            let rect = unsafe { output.GetDesc() }.unwrap().DesktopCoordinates;
            let rotation = Rotation::from_dxgi(desc.Rotation.0);
            let mode = (desc.ModeDesc.Width, desc.ModeDesc.Height);
            let desktop = (
                (rect.right - rect.left) as u32,
                (rect.bottom - rect.top) as u32,
            );
            eprintln!(
                "{name}: mode {}x{}, rotation {} ({rotation:?}), desktop {}x{}",
                mode.0, mode.1, desc.Rotation.0, desktop.0, desktop.1
            );
            if mode != desktop {
                eprintln!("{name}: NOTE the mode is not the desktop's size, as measured before");
            }
            let mut staged = None;
            for _ in 0..40 {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;
                if let Err(error) =
                    unsafe { duplication.AcquireNextFrame(100, &mut info, &mut resource) }
                {
                    if error.code() != DXGI_ERROR_WAIT_TIMEOUT {
                        eprintln!("{name}: AcquireNextFrame: {error}");
                    }
                    continue;
                }
                let texture: ID3D11Texture2D = resource.unwrap().cast().unwrap();
                let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { texture.GetDesc(&mut tex_desc) };
                let fresh = info.LastPresentTime != 0;
                eprintln!(
                    "{name}: frame {}x{}, presented {}, accumulated {}",
                    tex_desc.Width, tex_desc.Height, info.LastPresentTime, info.AccumulatedFrames
                );
                if fresh {
                    let image = (tex_desc.Width, tex_desc.Height);
                    if image != rotation.duplicated(mode) {
                        eprintln!(
                            "{name}: NOTE the image is not the mode turned as measured before"
                        );
                    }
                    let staging: ID3D11Texture2D = unsafe {
                        let mut tex = None;
                        device
                            .CreateTexture2D(
                                &make_staging_desc(image.0, image.1),
                                None,
                                Some(&mut tex),
                            )
                            .unwrap();
                        tex.unwrap()
                    };
                    unsafe { context.CopyResource(&staging, &texture) };
                    staged = Some((staging, image));
                }
                unsafe { duplication.ReleaseFrame() }.unwrap();
                if staged.is_some() {
                    break;
                }
            }
            let Some((staging, image)) = staged else {
                eprintln!("{name}: no new image within 4 s; skipped");
                continue;
            };
            let Some(gdi) = read_screen_gdi(&output, desktop) else {
                eprintln!("{name}: GDI read nothing (black or no desktop); skipped");
                continue;
            };
            assert_eq!(
                rotation.upright(image),
                desktop,
                "{name}: the image turned upright is the desktop's size"
            );
            let mut shares = Vec::new();
            let mut upright = Vec::new();
            for turn in TURNS {
                let size = turn.upright(image);
                let row_bytes = size.0 as usize * 4;
                let mut picture = frame_buffer(row_bytes * size.1 as usize);
                copy_staging(&context, &staging, image, turn, row_bytes, &mut picture).unwrap();
                let share = matching_share(&picture, size, &gdi, desktop);
                eprintln!(
                    "{name}: turned {turn:?}, {:.1}% matches GDI's picture",
                    share * 100.0
                );
                shares.push((turn, share));
                if turn == rotation {
                    upright = picture;
                }
            }
            if let Some(dir) = &dump {
                std::fs::create_dir_all(dir).unwrap();
                write_bmp(&dir.join(format!("{name}-upright.bmp")), desktop, &upright);
                write_bmp(&dir.join(format!("{name}-gdi.bmp")), desktop, &gdi);
            }
            let share = shares
                .iter()
                .find(|(turn, _)| *turn == rotation)
                .map(|&(_, share)| share)
                .unwrap();
            assert!(
                share > 0.75,
                "{name}: the upright picture is not the desktop"
            );
            for &(turn, other) in &shares {
                assert!(
                    turn == rotation || share - other >= CLEAR_MARGIN,
                    "{name}: turned {rotation:?} matches {:.1}% and turned {turn:?} {:.1}%: \
                     this desktop does not tell the turns apart (Pattern-Window.ps1)",
                    share * 100.0,
                    other * 100.0
                );
            }
            compared += 1;
        }
        assert!(
            compared > 0,
            "no display was compared (ETERNAL_ROTATION_ONLY={})",
            only.as_deref().unwrap_or("unset")
        );
    }

    /// Native: a real D3D11CreateDevice held past its limit. The caller gets
    /// the timeout on time, a second attempt is refused at once, the late
    /// device is released on its own thread, and then a device is created.
    /// `cargo test -p eternal-host --lib a_real_device_creation -- --ignored --nocapture`
    #[test]
    #[ignore = "native: needs a Windows graphics adapter"]
    fn a_real_device_creation_that_stalls_recovers() {
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        std::env::set_var("ETERNAL_SIMULATE_STALL", "d3d11_create_device,encoder_open");
        let adapter = || {
            let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
            unsafe { factory.EnumAdapters1(0) }.unwrap()
        };
        let mut beats = 0;
        let started = Instant::now();
        let held = create_device(adapter(), || beats += 1);
        let waited = started.elapsed();
        assert!(matches!(held, Err(Stall::TimedOut { .. })), "{held:?}");
        assert!(
            waited >= Duration::from_secs(4) && waited < Duration::from_secs(6),
            "{waited:?}"
        );
        assert!(beats >= 60, "{beats} heartbeats in {waited:?}");
        let started = Instant::now();
        let refused = create_device(adapter(), || {});
        assert!(matches!(refused, Err(Stall::Refused { .. })), "{refused:?}");
        assert!(started.elapsed() < Duration::from_millis(500));
        // The held call creates its device 8 s after it began, and drops it.
        let deadline = Instant::now() + Duration::from_secs(60);
        while crate::stall::abandoned(Call::D3d11CreateDevice) > 0 {
            assert!(
                Instant::now() < deadline,
                "the late device was not released"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let device = create_device(adapter(), || {}).unwrap().unwrap();
        assert!(unsafe { device.GetImmediateContext() }.is_ok());
    }
}
