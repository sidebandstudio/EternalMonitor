// A GUI program, so Windows opens no console window next to the app. Debug
// builds too: CI checks the build it makes, and a terminal still shows the
// log because the host joins its console (`console::join_parent_console`).
#![windows_subsystem = "windows"]

use std::sync::mpsc;

use eternal_host::control::{GuiControl, SharedControl};
#[cfg(not(target_os = "macos"))]
use eternal_host::discovery;
use eternal_host::pipeline::DEFAULT_BITRATE_BPS;
use eternal_host::{capture, clock, gpu, gui, logging, stats, vdd};
use tracing::{error, info};
use tracing_subscriber::fmt::writer::MakeWriterExt;
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The home page's "Fix it" for a Windows Firewall block starts this
    // exe as administrator to change the firewall rules for this exe, and
    // nothing else: no settings, log, window or single-instance check.
    eternal_host::firewall_fix::run_if_requested();
    // The uninstaller asks for this before it removes the program.
    #[cfg(any(windows, target_os = "linux"))]
    eternal_host::clean_up::run_if_requested();
    // The helper an AI agent starts, with no window, settings or log either.
    eternal_host::agents::bridge::run_if_requested();
    #[cfg(any(windows, target_os = "macos"))]
    eternal_host::audio::quiet::run_if_requested();
    // A fixture pointed at a regular build must not silently use the
    // installed pairings instead of the temporary store it requested.
    #[cfg(not(feature = "test-hooks"))]
    if std::env::var_os("ETERNAL_KEYRING_IN_MEMORY").is_some() {
        return Err("Temporary pairings require an EternalMonitor test build (test-hooks)".into());
    }
    #[cfg(target_os = "linux")]
    eternal_host::audio::run_router_if_requested();
    // All hosts take an optional UDP port before any mode switches. Keep
    // the synthetic host's port 0 for tests that request an ephemeral port.
    let host_port = || std::env::args().nth(1).and_then(|s| s.parse::<u16>().ok());
    #[cfg(not(target_os = "linux"))]
    let port = host_port();
    #[cfg(target_os = "linux")]
    let (port, linux_cli, restart) = if capture::synthetic_requested() {
        (host_port(), None, false)
    } else {
        use capture::linux::Launch;
        let (port, launch) = Launch::parse(std::env::args().skip(1))?;
        match launch {
            Launch::Help => {
                println!("{}", capture::linux::HELP);
                return Ok(());
            }
            Launch::Window => (port, None, false),
            Launch::Restart => (port, None, true),
            Launch::Capture(options) => (port, Some(options), false),
        }
    };
    let listen_port = port.unwrap_or(9876);
    #[cfg(target_os = "linux")]
    let (linux, command_line) = (!capture::synthetic_requested(), linux_cli.is_some());
    #[cfg(not(target_os = "linux"))]
    let (linux, command_line) = (false, false);
    let headless = command_line || std::env::var("ETERNAL_HEADLESS").is_ok_and(|v| v.trim() == "1");
    // Before anything below creates the settings folder or a file in it: a
    // folder that held nothing means a fresh install, which starts with its
    // own defaults. Upgrades keep what they have.
    eternal_host::settings::note_launch();
    #[cfg(target_os = "linux")]
    let _linux_lock = if linux {
        let show =
            !headless && !eternal_host::autostart::started_at_sign_in(std::env::args_os().skip(1));
        let Some(lock) = capture::linux::lock_settings(show, restart)? else {
            return Ok(());
        };
        // winit loads its X11 keyboard library only when creating the
        // window and panics if the runtime package is absent. Check it
        // before starting any services. A CLI or Wayland host needs no X11.
        if !headless
            && !capture::linux::wayland()
            && std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty())
            && xkbcommon_dl::x11::xkbcommon_x11_option().is_none()
        {
            return Err("Install libxkbcommon-x11 (libxkbcommon-x11-0 on Debian and Ubuntu) to open the X11 window.".into());
        }
        Some(lock)
    } else {
        None
    };
    // Helper modes are dispatched first, before logging and before the
    // single-instance check below: a `--failure-reporter` copy outlives the
    // host it watches and must never be turned away as a second instance,
    // open the session log or touch the virtual display the way a host does.
    eternal_host::startup::run_reporter_if_requested();
    // Before any DXGI query or window (a restart copy's message too):
    // monitor rects and injected input must be physical pixels from the
    // start, not only once the GUI's event loop opts in. Unaware, a 125%
    // monitor reports 2048x1152 instead of 2560x1440.
    #[cfg(windows)]
    eternal_host::input::windows_inject::become_per_monitor_dpi_aware();

    // A copy started by "Restart EternalMonitor" tells the old window it runs
    // before anything else, then waits for the old host to exit and takes
    // over its single-instance mutex (or explains and exits).
    let restart_started = std::time::Instant::now();
    let restarted = eternal_host::relaunch::take_over_if_requested();
    let restart_wait = restarted.is_some().then(|| restart_started.elapsed());
    eternal_host::console::join_parent_console();
    // "Start with Windows": the window goes to the taskbar once it draws.
    let at_sign_in = eternal_host::autostart::started_at_sign_in(std::env::args_os().skip(1));

    // One host per installation; a second launch shows the first one and
    // exits. Checked after helper-mode dispatch and before anything a host
    // owns: opening the session log rotates it and the uploader drains the
    // shared outbox, so a launch that loses here must not reach either, and
    // must not reset the virtual display the first host is streaming.
    let instance = match restarted {
        Some(Some(instance)) => instance,
        Some(None) => return Ok(()),
        None => {
            // Only a launch the user started brings the window up.
            let Some(instance) = eternal_host::single_instance::acquire(!at_sign_in) else {
                eprintln!("EternalMonitor is already running");
                return Ok(());
            };
            instance
        }
    };
    // From here, a launch the user starts asks this one to keep its window up.
    let sign_in = at_sign_in.then(eternal_host::single_instance::show_requests);

    // Anchor the process-wide media clock before anything else runs.
    clock::init();

    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,mdns_sd=warn"));
    let (stdout_writer, _stdout_guard) = logging::non_blocking_output(std::io::stdout());
    let (memory_writer, _session_guard) = logging::MemoryLogWriter::start();
    let stdout_layer = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_writer(stdout_writer.with_max_level(tracing::Level::INFO))
        .with_filter(logging::MdnsDedupFilter::new());
    let memory_layer = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_ansi(false)
        .with_writer(move || memory_writer.clone())
        .with_filter(logging::MdnsDedupFilter::new());

    let logs = tracing_subscriber::registry().with(env_filter);
    #[cfg(feature = "browser-viewer")]
    let logs = logs.with(tracing_subscriber::filter::filter_fn(
        eternal_host::browser::may_log,
    ));
    logs.with(stdout_layer)
        .with(memory_layer)
        .with(eternal_host::diagnostics::FallbackWatch)
        .init();

    let _uploads = eternal_host::telemetry::UploadGuard::start();

    info!(
        path = %logging::session_log_path().display(),
        "Session log file initialized"
    );
    if let Some(problem) = &instance.problem {
        tracing::warn!(%problem, "Could not check for another EternalMonitor");
    }
    if let Some(waited) = restart_wait {
        info!(
            waited_ms = waited.as_millis() as u64,
            "Started by Restart EternalMonitor once the previous copy had exited"
        );
    }

    #[cfg(windows)]
    eternal_host::audio::quiet::bring_back();
    // The output a host and its audio helper left as they were ended at once.
    #[cfg(target_os = "linux")]
    if linux {
        eternal_host::audio::give_back_outputs();
    }

    // The other graphics card's driver may be what ends the app, so this comes
    // before anything asks for one.
    if eternal_host::fix::before_any_graphics() {
        return Ok(());
    }

    // The installed host has its own instance lock. Detect a live stream
    // listener before Dev attempts to clean up the shared display driver.
    if eternal_host::build_identity::DEVELOPER {
        eternal_host::build_identity::check_port(listen_port)?;
    }

    // Never leave a virtual display attached across runs. If a previous run crashed or was
    // force-killed while streaming the virtual extended display, the VDD device is still enabled
    // and shows up as a phantom monitor. Disabling it at startup, unless Windows already reports it
    // disabled, guarantees the managed display only ever exists while EternalMonitor is actively
    // using it. It runs beside startup: a slow or hung task used to hold a Mirror stream's first
    // frame for up to 30 s.
    vdd::disable_in_background();

    // Belt-and-suspenders: a panic anywhere (GUI, supervisor, pipeline threads) must still tear
    // the virtual display down before the process unwinds, so a crash can't strand a phantom
    // monitor. A panic or native crash that ends the process is also shown to the user and
    // queued for support instead of the window closing without a word.
    eternal_host::startup::install_failure_hooks();
    eternal_host::startup::take_previous_crashes();
    // Before the renderer: a new version that fails to start still logs how
    // the update to it went.
    eternal_host::updates::report_previous_update();

    // Initialize FFmpeg early so encoder probing works during GPU detection
    if let Err(e) = ffmpeg_next::init() {
        error!(error = %e, "FFmpeg init failed");
        return Err(eternal_host::startup::fatal(e).into());
    }
    eternal_host::diagnostics::install_ffmpeg_logging();
    eternal_host::diagnostics::log_system_report();

    // Load persisted settings BEFORE the first pipeline spawns, so generation
    // 0 already streams with the user's bitrate/fps/encoder/display/codec.
    // (Previously only the GUI applied them, seconds later — and headless
    // runs never did.) The GUI re-applies the same values at startup, which
    // is idempotent.
    let mut persisted = eternal_host::settings::SettingsFile::load();
    #[cfg(target_os = "linux")]
    if linux {
        if let Some(id) = persisted.linux_graphics_card.as_deref() {
            gpu::select_linux_card(id);
        }
    }
    let gpu_info = gpu::GpuInfo::detect();

    // Best-effort capture source for the banner — reflects the default (primary). The
    // authoritative per-run source (including a persisted/fallback selection) is logged
    // inside the capture loop when the stream starts. Time-boxed with GPU
    // detection: it would wait on the same driver.
    let capture_summary = if linux {
        "Linux desktop".to_owned()
    } else {
        capture::listing::startup_display_label()
    };

    if eternal_host::settings::fresh_install() {
        // Saved with the pairing token below.
        persisted.start_new_install(capture::second_screen::on_windows_11());
    }
    if let Some(dir) = eternal_host::settings::app_data_dir() {
        persisted.leave_old_input(&dir);
    }
    // The address the stream binds (transport::start_sender), with the
    // Listen on choice applied.
    let listen_ip = eternal_host::network::listen_ip_now(&persisted.listen_on);

    info!("══════════════════════════════════");
    info!(
        "  {} v{}",
        eternal_host::build_identity::NAME,
        eternal_host::build_identity::version()
    );
    info!("  GPU:     {} ({})", gpu_info.name, gpu_info.vendor);
    info!("  VRAM:    {} MB", gpu_info.dedicated_vram_mb);
    info!("  Encoder: {}", gpu_info.codec_display_name);
    info!("  Capture: {}", capture_summary);
    info!("  Listen:  {}:{}", listen_ip, listen_port);
    info!("══════════════════════════════════");
    eternal_host::network::log_addresses();

    let auth_token = persisted
        .ensure_auth_token()
        .map_err(eternal_host::startup::fatal)?;
    let initial_bitrate = if persisted.bitrate_mbps > 0.0 {
        (persisted.bitrate_mbps * 1_000_000.0).round() as u32
    } else {
        DEFAULT_BITRATE_BPS
    };

    let this_mac = eternal_host::capture::shares_this_mac();
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(unused_mut))]
    let mut shared = SharedControl::new(listen_port, initial_bitrate);
    #[cfg(target_os = "macos")]
    if this_mac {
        shared.use_this_mac();
    }
    #[cfg(target_os = "linux")]
    if linux {
        if !linux_cli.as_ref().is_some_and(|o| o.tablet)
            && ffmpeg_next::encoder::find_by_name("libx264").is_none()
        {
            return Err("Linux screen sharing requires FFmpeg with libx264".into());
        }
        capture::linux::install(&mut shared, linux_cli.clone(), &persisted)
            .map_err(|error| error.to_string())?;
    }
    {
        let mut pairing = shared.pairing.lock();
        pairing.configure(linux || persisted.require_pairing, auth_token);
        pairing.log_code();
        pairing.log_if_off();
    }
    shared.computer.restore(persisted.computer_name.as_deref());
    shared
        .computer
        .suggest(eternal_host::i18n::resolve(persisted.language.as_deref()));
    // The tests that start this app with today's connection say 0.
    let transport_v3 = linux
        || match std::env::var("ETERNAL_TRANSPORT_V3") {
            Ok(value) if value.trim() == "0" => false,
            _ => persisted.transport_v3,
        };
    if transport_v3 {
        if let Some(dir) = eternal_host::settings::app_data_dir() {
            shared.pairing.lock().ipads = eternal_host::ipads::Ipads::open(
                dir.join(eternal_host::ipads::RECORD),
                eternal_host::settings::fresh_install(),
                eternal_host::ipads::BUILT,
                eternal_host::ipads::now_s(),
            );
        }
        eternal_host::transport::v3::enable(&shared);
        if linux && headless && !matches!(eternal_host::transport::v3::paired(&shared), Some(Ok(_)))
        {
            return Err("Could not open Linux pairings. Unlock the desktop's Secret Service and check the settings directory.".into());
        }
        if !headless {
            shared.pairing.lock().has_window();
        }
    }
    // Each Troubleshooting knob: an environment variable (developers, CI)
    // wins, then the saved setting, then Automatic.
    let overrides = eternal_host::troubleshooting::Overrides::from_process(&persisted)
        .map_err(eternal_host::startup::fatal)?;
    let gpu_value = eternal_host::gpu_preference::read_value().ok().flatten();
    overrides.log(eternal_host::gpu_preference::preference_in(
        gpu_value.as_deref(),
    ));
    if let Some(record) = persisted.gpu_switch.as_mut().filter(|r| r.checking) {
        let saved =
            eternal_host::gpu_preference::started_after_switch(record, gpu_value.as_deref());
        info!(
            gpu = %record.gpu,
            preference = ?record.preference,
            saved,
            "Graphics card switch: started again after the switch"
        );
        if !saved {
            let _ = persisted.save();
        }
    }
    let max_dgram = overrides.max_dgram.value;
    shared
        .max_dgram
        .store(u32::from(max_dgram), std::sync::atomic::Ordering::SeqCst);
    info!(max_dgram, "Media packet size configured");
    shared.target_fps.store(
        overrides.target_fps.value,
        std::sync::atomic::Ordering::SeqCst,
    );
    #[cfg(target_os = "linux")]
    if let Some(opts) = &linux_cli {
        shared
            .target_fps
            .store(opts.fps, std::sync::atomic::Ordering::SeqCst);
    }
    *shared.encoder_override.lock() = overrides.encoder.value.clone();
    *shared.encoder_input.lock() = overrides.encoder_input.value;
    *shared.gpu_switch.lock() = persisted.gpu_switch.clone();
    if let Some(dir) = eternal_host::settings::app_data_dir() {
        *shared.vdd_resolutions.lock() = eternal_host::vdd_settings::ResolutionMemory::open(
            dir.join(eternal_host::vdd_settings::RESOLUTION_RECORD),
        );
        // Every Mac app has started devices at a size that is easy to read.
        {
            let mut sizes = shared.vdd_resolutions.lock();
            sizes.normal_text = persisted.new_ipads_normal_text || this_mac;
            sizes.duo_bigger_text = this_mac;
        }
        *shared.vdd_cursor.lock() = eternal_host::vdd_settings::CursorMemory::open(
            dir.join(eternal_host::vdd_settings::CURSOR_RECORD),
        );
        shared.desk.open(&dir);
        shared.deck.open(&dir);
        shared.refresh_rates.open(&dir);
        if let Some((agent_dir, place)) = eternal_host::agents::channel::profile() {
            shared.agents.open(&agent_dir, place);
            // A folder can be on a network that is gone.
            let agents = std::sync::Arc::clone(&shared.agents);
            std::thread::spawn(move || {
                let folders = eternal_host::agents::connect::Folders::of_this_user();
                if let (Some(folders), Ok(program)) = (folders, std::env::current_exe()) {
                    agents.mend(&folders, &program);
                }
            });
        }
        shared
            .session
            .lock()
            .keep_large_hevc_refusals(dir.join(eternal_host::transport::LARGE_HEVC_RECORD));
    }
    *shared.capture_target.lock() =
        eternal_host::control::CaptureTarget::from_setting(persisted.capture_display.as_deref());
    *shared.tablet_target.lock() =
        eternal_host::control::CaptureTarget::from_setting(persisted.tablet_display.as_deref());
    shared
        .mark_pen
        .store(persisted.tablet_ring, std::sync::atomic::Ordering::SeqCst);
    // The Mac host has no tablet mode yet.
    shared.restore_tablet_mode(persisted.tablet_mode && !this_mac && !command_line);
    eternal_host::remote_config::load();
    #[cfg(windows)]
    eternal_host::capture::second_screen::load_memory(&shared);
    #[cfg(windows)]
    eternal_host::capture::second_screen::check_windows(&shared);
    eternal_host::remote_config::log_launch();
    #[cfg(target_os = "linux")]
    if linux && linux_cli.as_ref().is_none_or(|o| o.camera) {
        match eternal_host::camera::Camera::on_linux(command_line || persisted.camera_for_calls) {
            Ok(camera) => drop(shared.camera.set(camera)),
            Err(error) => tracing::warn!(%error, "The camera could not be started"),
        }
    }
    #[cfg(windows)]
    if eternal_host::camera::IS_OFFERED && transport_v3 {
        match eternal_host::camera::Camera::on_this_pc(&persisted) {
            Ok(camera) => drop(shared.camera.set(camera)),
            Err(error) => tracing::warn!(%error, "The camera could not be started"),
        }
    }
    shared
        .hevc_enabled
        .store(overrides.hevc.value, std::sync::atomic::Ordering::SeqCst);
    shared.audio_enabled.store(
        persisted.sound_on_device(this_mac),
        std::sync::atomic::Ordering::SeqCst,
    );
    #[cfg(target_os = "linux")]
    if let Some(opts) = &linux_cli {
        *shared.capture_target.lock() = opts.target();
        shared
            .hevc_enabled
            .store(opts.hevc, std::sync::atomic::Ordering::SeqCst);
        shared
            .audio_enabled
            .store(opts.sound, std::sync::atomic::Ordering::SeqCst);
        shared
            .tablet_requested
            .store(opts.tablet, std::sync::atomic::Ordering::SeqCst);
    }
    shared.computer_plays_too.store(
        persisted.computer_plays_too(this_mac),
        std::sync::atomic::Ordering::SeqCst,
    );
    *shared.vdd_orientation.lock() = persisted.vdd_orientation;

    if persisted.listen_on != eternal_host::network::ListenOn::All {
        info!(
            listen_on = persisted.listen_on.label(),
            "Stream listens on one network (Settings > Advanced)"
        );
    }
    *shared.listen_on.lock() = persisted.listen_on.clone();
    let listen_addr = gui::listen_address(&persisted.listen_on, listen_port);
    {
        let target_addr = shared.target_addr.lock().to_string();
        let mut stats = stats::PIPELINE_STATS.lock();
        stats.set_bitrate(initial_bitrate);
        stats.set_listen_addr(listen_addr);
        stats.set_target_addr(target_addr);
        stats.set_gpu_name(gpu_info.name.clone());
        stats.set_codec_name(gpu_info.codec_display_name.clone());
    }

    eternal_host::firewall::watch(listen_port);
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let _diagnostics = eternal_host::diagnostics::Monitor::start(shared.clone());
    let gui_control = GuiControl {
        shared: shared.clone(),
        supervisor_tx: supervisor_tx.clone(),
    };
    /// Set by the termination-signal handler; the headless loop polls it.
    static SHUTDOWN_REQUESTED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    #[cfg(unix)]
    extern "C" fn on_terminate_signal(_signal: libc::c_int) {
        // Async-signal-safe: only flag stores — the polling loop, or the
        // window, does the work.
        SHUTDOWN_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        gui::CLOSE_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(windows)]
    unsafe extern "system" fn on_console_control(event: u32) -> windows::Win32::Foundation::BOOL {
        use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
        if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT {
            SHUTDOWN_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            true.into()
        } else {
            false.into()
        }
    }

    // An iPad looking for PCs starts waking the encoder's graphics card, which
    // a laptop powers off when idle (see `gpu_wake`).
    #[cfg(not(target_os = "macos"))]
    let wake_shared = shared.clone();
    #[cfg(not(target_os = "macos"))]
    let mut wake_gate = eternal_host::gpu_wake::WakeGate::default();
    #[cfg(not(target_os = "macos"))]
    let on_browse = move || {
        wake_shared
            .ipad_looks
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // The card of the encoder that streams, as its last open published.
        let Some(adapter_index) = *wake_shared.wake_adapter.lock() else {
            return;
        };
        let sessions = wake_shared.session.lock().sessions_started();
        if wake_gate.browse(
            std::time::Instant::now(),
            wake_shared.client_connected(),
            sessions,
        ) {
            // A HELLO between here and the wake's device takes priority.
            let shared = wake_shared.clone();
            eternal_host::gpu_wake::wake(adapter_index, move || {
                !shared.client_connected() && shared.session.lock().sessions_started() == sessions
            });
        }
    };

    // Seed the wake adapter from the initial GPU detection so iPad discovery
    // can wake the encoder card before the first session opens an encoder.
    *shared.wake_adapter.lock() =
        eternal_host::gpu_wake::wake_adapter_for(&gpu_info.encoder_name, &gpu_info);

    #[cfg(not(target_os = "macos"))]
    let computer = shared.computer.clone();
    if !headless {
        shared.screen_controls.expect_window();
    }
    #[cfg(all(debug_assertions, feature = "test-hooks"))]
    let mut test_window = headless
        .then(|| gui::test_window::TestWindow::from_the_environment(&gui_control))
        .flatten();
    let supervisor_thread = std::thread::spawn(move || {
        eternal_host::supervisor::run(listen_port, shared, gpu_info, supervisor_tx, supervisor_rx);
    });

    #[cfg(not(target_os = "macos"))]
    let mdns = discovery::advertise_service(listen_port, computer, on_browse);
    #[cfg(target_os = "macos")]
    let mdns = eternal_host::local_network::announce(gui_control.shared.clone(), listen_port);
    #[cfg(target_os = "linux")]
    let _power = linux.then(|| eternal_host::power::linux::watch(gui_control.shared.clone()));

    #[cfg(feature = "browser-viewer")]
    let browser_viewer = {
        use eternal_host::transport::browser::{BrowserAction as Action, BrowserState as State};
        let shared = &gui_control.shared;
        let door = shared.pairing.lock().browser_door();
        door.set_enabled(persisted.browser_viewer);
        let _ = shared.browsers.controls.set(Box::new(move |action| {
            match action {
                Action::Read => {}
                Action::Enable(on) => door.set_enabled(on),
                Action::Begin => {
                    if door.begin().is_err() {
                        return State::Unavailable;
                    }
                }
                Action::Control(on) => door.allow_control(on),
                Action::Close => door.cancel(),
                Action::Cancel => door.withdraw(),
                Action::Disconnect => door.disconnect(),
            }
            if let Some(name) = door.connected() {
                return State::Connected(name);
            }
            match door.status() {
                "ready" => match door.invitation() {
                    Some(invite) => State::Invite {
                        address: invite.address,
                        code: invite.code,
                        qr: invite.qr,
                        remaining: invite.remaining,
                        control: invite.control,
                    },
                    None => State::Ready,
                },
                "pairing_off" => State::PairingOff,
                _ => State::Unavailable,
            }
        }));
        eternal_host::browser::BrowserViewer::start_for_app(shared.clone())
    };

    // The quit path, once: after the window closes (or the headless loop
    // ends), or from the first-paint watcher when the user quits while the
    // window's thread is stuck in the graphics driver and may never return.
    let quit_control = gui_control.clone();
    let quit_once: QuitOnce = std::sync::Arc::new(parking_lot::Mutex::new(Some(Box::new(
        move |window_error: Option<String>| {
            let stop_streaming = || {
                eternal_host::diagnostics::log_session_end_at_quit(&quit_control.shared);
                quit_control.shared.stop();
                quit_control.request_shutdown();

                // Never leave the virtual display attached after we exit — it should only exist while
                // EternalMonitor is actively using it. No Enable starts once the second screen worker
                // is shut down, so this Disable is the last change. If it may still be on, the failure
                // reporter turns it off after this process exits.
                eternal_host::capture::second_screen::shut_down(&quit_control.shared);
                eternal_host::startup::display_off_at_quit(vdd::disable);
                #[cfg(target_os = "macos")]
                eternal_host::capture::release_second_screen_at_quit();
            };
            // A window error is saved first and shown after the cleanup, as a panic is.
            match window_error {
                Some(detail) => eternal_host::startup::report_after(&detail, stop_streaming),
                None => stop_streaming(),
            }

            // Give the supervisor a bounded amount of time to shut down cleanly,
            // exiting the moment it finishes instead of always burning the full
            // window. If it doesn't finish (blocked on DXGI acquire, etc.),
            // force-exit so the process never lingers as an invisible zombie.
            let (supervisor_done_tx, supervisor_done_rx) = mpsc::channel();
            std::thread::spawn(move || {
                if let Err(error) = supervisor_thread.join() {
                    error!(error = ?error, "Supervisor thread panicked");
                }
                let _ = supervisor_done_tx.send(());
            });

            // Say goodbye on mDNS while the supervisor winds down, so iPads drop the
            // host from their scan list promptly (process::exit skips destructors —
            // without this no goodbye is ever sent).
            #[cfg(target_os = "macos")]
            drop(mdns.lock().take());
            #[cfg(not(target_os = "macos"))]
            if let Some(mdns) = mdns {
                discovery::say_goodbye(mdns);
            }

            if supervisor_done_rx
                .recv_timeout(std::time::Duration::from_secs(3))
                .is_err()
            {
                tracing::warn!("Supervisor did not shut down within 3s — forcing exit");
            }

            #[cfg(target_os = "linux")]
            capture::linux::finish(&quit_control.shared);
            // The stream has said goodbye to its client; a browser has it from
            // there. This gives the last words time to leave.
            #[cfg(feature = "browser-viewer")]
            if let Some(browser_viewer) = browser_viewer {
                browser_viewer.stop(std::time::Duration::from_secs(1));
            }

            // Release every key and button the iPad left held, behind whatever the
            // last stream queued, unless Windows is stuck.
            quit_control
                .shared
                .input
                .finish(std::time::Duration::from_millis(500));

            // The window is gone and the display is off, so a slow disk keeps no one
            // waiting on screen: give the second screen record up to 30 s to land.
            eternal_host::capture::second_screen::finish_saving(&quit_control.shared);

            eternal_host::startup::simulate_slow_exit();
            info!("EternalMonitor shutting down");
            // process::exit skips destructors. Flush the log writers and the upload
            // outbox first, so a normal quit is told apart from a crash.
            logging::flush_before_exit(_session_guard, _uploads, _stdout_guard);
            eternal_host::startup::finish();
            std::process::exit(0);
        },
    ))));

    // Sleep, shutdown and sign-out end the iPad's session with a goodbye. An
    // installer closing the app takes the quit path, as Quit EternalMonitor does.
    #[cfg(windows)]
    eternal_host::power::watch(gui_control.shared.clone(), {
        let quit_once = std::sync::Arc::clone(&quit_once);
        Box::new(move || {
            gui::quitting_from_outside();
            let quit = quit_once.lock().take();
            if let Some(quit) = quit {
                quit(None);
            }
        })
    });

    let mut window_error = None;
    // SIGTERM/SIGINT/SIGHUP end a headless run, or close the window, through the
    // same teardown as a quit from the window.
    #[cfg(unix)]
    fn install_signals() {
        unsafe {
            let handler = on_terminate_signal as extern "C" fn(libc::c_int);
            libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
            libc::signal(libc::SIGINT, handler as libc::sighandler_t);
            // The terminal it was started from closes, unless it was told to
            // outlive that (nohup).
            if libc::signal(libc::SIGHUP, handler as libc::sighandler_t) == libc::SIG_IGN {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
            }
        }
    }
    #[cfg(unix)]
    install_signals();
    // Headless mode for automation (the iOS E2E harness runs the host without
    // a window): stream until SIGTERM/SIGINT, then fall through to the same
    // clean teardown as a GUI quit — mDNS goodbye, VDD disable, bounded
    // supervisor join. (Previously a kill skipped all of that.)
    if headless {
        if linux {
            let address = gui::shown_address(listen_ip, listen_port);
            eprintln!("Linux host ready at {address}. Choose this computer on your iPad or iPhone. Press Ctrl+C to stop.");
        } else {
            info!("ETERNAL_HEADLESS=1 — running without GUI until terminated");
        }
        #[cfg(windows)]
        unsafe {
            eternal_host::console::ensure_console();
            if let Err(error) = windows::Win32::System::Console::SetConsoleCtrlHandler(
                Some(on_console_control),
                true,
            ) {
                tracing::warn!(%error, "Could not register the console shutdown handler");
            }
        }
        let log_e2e = std::env::var("ETERNAL_E2E_LOG").is_ok_and(|v| v == "1");
        let mut last_sample = std::time::Instant::now();
        let mut last_link = None;
        #[cfg(target_os = "linux")]
        let mut displayed_code = None;
        while !SHUTDOWN_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(250));
            #[cfg(target_os = "linux")]
            if linux {
                let code = gui_control.shared.pairing.lock().code();
                if displayed_code != Some(code) {
                    eprintln!("Pairing code {code:06}. Keep this private.");
                    displayed_code = Some(code);
                }
            }
            #[cfg(all(debug_assertions, feature = "test-hooks"))]
            if let Some(window) = &mut test_window {
                window.pass();
                continue;
            }
            eternal_host::capture::second_screen::retry_saving(&gui_control.shared);
            // Whoever starts it like that wants its cable.
            eternal_host::transport::cable::wish(eternal_host::transport::cable::Wish::Person {
                iphone: Some(true),
            });
            if log_e2e && last_sample.elapsed() >= std::time::Duration::from_secs(1) {
                last_sample = std::time::Instant::now();
                let sample = stats::PIPELINE_STATS.lock().clone();
                info!(
                    captured = sample.capture_frame_count,
                    encoded = sample.encode_frame_count,
                    sent = sample.transport_packets_sent,
                    capture_fps = sample.capture_fps,
                    encode_fps = sample.encode_fps,
                    send_fps = sample.transport_fps,
                    encode_us = sample.encode_time_us,
                    retransmits = sample.transport_retransmits,
                    "E2E_HOST_STATS"
                );
                // The QR code the window would show, on stdout alone: it
                // pairs an iPad, so no log keeps it.
                let link = eternal_host::transport::v3::qr_link(
                    &gui_control.shared,
                    &sample.listen_addr,
                    None,
                );
                if link != last_link {
                    if let Some(link) = &link {
                        println!("E2E_QR {}", link.as_str());
                    }
                    last_link = link;
                }
            }
        }
        info!("Termination signal received — shutting down cleanly");
    } else if let Err(e) = gui::run_gui(gui_control.clone(), sign_in, {
        let quit_once = std::sync::Arc::clone(&quit_once);
        std::sync::Arc::new(move || {
            let quit = quit_once.lock().take();
            if let Some(quit) = quit {
                quit(None);
            }
            // Another thread is quitting. macOS ends the process as soon as
            // its window's thread goes on.
            #[cfg(target_os = "macos")]
            loop {
                std::thread::park();
            }
        })
    }) {
        error!(error = %e, "GUI exited with error");
        window_error = Some(format!("Window error: {e}"));
    }

    // A launch from now on waits until this host is gone, however long that
    // takes. For an update it must not: the host started then would keep Setup
    // from installing.
    if gui_control.shared.handoff.holder() != Some(eternal_host::handoff::Handoff::Update) {
        eternal_host::single_instance::note_closing();
    }

    // The quit path ends the process. Without it, the first-paint watcher
    // took it and is ending the process.
    let quit = quit_once.lock().take();
    if let Some(quit) = quit {
        quit(window_error);
    }
    loop {
        std::thread::park();
    }
}

/// The quit path; taken by whichever ends the process first.
type QuitOnce = std::sync::Arc<parking_lot::Mutex<Option<Box<dyn FnOnce(Option<String>) + Send>>>>;
