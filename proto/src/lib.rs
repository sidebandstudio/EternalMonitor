//! eternal-wire: every byte format and pure protocol/bitstream rule shared by
//! the EternalMonitor host, tests, and tooling. No ffmpeg, no Win32 — this
//! crate compiles and tests on every platform.
//!
//! - [`v2`] — the wire protocol (media fragments + control plane)
//! - [`v3`] — the authenticated handshake and sealed records (not yet used by
//!   the host or the iPad)
//! - [`h264`] — H.264 bitstream normalization/inspection used by the encoder
//! - [`hevc`] — H.265 NAL classification for the HEVC streaming path
//! - [`camera`] — the device's camera for the PC's programs
//! - [`name`] — the rule for names people give their computers and devices
//! - [`reassembly`] — fragment reassembly mirroring the iPad's semantics

pub mod camera;
pub mod h264;
pub mod hevc;
pub mod microphone;
pub mod name;
pub mod reassembly;
pub mod v2;
pub mod v3;
