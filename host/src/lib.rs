//! EternalMonitor host library. The binary (`main.rs`) is a thin bootstrap
//! over these modules; end-to-end tests drive the same pipeline headlessly.

pub mod agents;
pub mod arrangement;
pub mod audio;
pub mod autostart;
#[cfg(target_os = "macos")]
pub mod bonjour;
#[cfg(feature = "browser-viewer")]
pub mod browser;
pub mod build_identity;
pub mod camera;
pub mod capture;
#[cfg(any(windows, target_os = "linux", test))]
pub mod clean_up;
pub mod clock;
pub mod computer_name;
pub mod console;
pub mod control;
pub mod deck;
pub mod device_settings;
pub mod diagnostics;
pub mod discovery;
pub mod display_guard;
#[cfg(any(target_os = "macos", test))]
pub mod display_profile;
pub mod display_scale;
pub mod encoder;
pub mod feedback;
pub mod firewall;
pub mod firewall_fix;
pub mod fix;
pub mod gpu_preference;
pub mod gpu_wake;
pub mod gui;
pub mod handoff;
pub mod i18n;
pub mod input;
pub mod ipads;
#[cfg(target_os = "macos")]
pub mod local_network;
pub mod local_time;
pub mod log_repeat;
pub mod logging;
#[cfg(any(windows, target_os = "linux", test))]
mod mic_output;
#[cfg(any(windows, target_os = "linux", test))]
mod microphone;
pub mod network;
pub mod pairing;
pub mod picture;
pub mod pipeline;
#[cfg(target_os = "linux")]
mod pipewire_loop;
pub mod power;
pub mod refresh_rates;
pub mod relaunch;
pub mod remote_config;
pub mod screen_controls;
pub mod settings;
pub mod sharp_text;
pub mod single_instance;
pub mod stall;
pub mod star;
pub mod startup;
pub mod stats;
pub mod supervisor;
pub mod transport;
pub mod troubleshooting;
pub mod updates;
pub mod vdd;
pub mod vdd_device;
pub mod vdd_driver_log;
pub mod vdd_settings;
pub mod vdd_snapshot;
#[cfg(any(target_os = "macos", test))]
pub mod virtual_display;
pub mod whats_new;

#[cfg(windows)]
pub mod gpu;
#[cfg(not(windows))]
#[path = "gpu_other.rs"]
pub mod gpu;

#[cfg(all(windows, test))]
mod graphics_memory;

pub mod telemetry;
