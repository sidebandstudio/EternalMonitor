//! The camera of an iPad or iPhone, for the programs on a Windows 11 PC.
//!
//! - [`wire`]: the messages between the device and the host
//! - [`spare`]: pieces that stand in for lost ones
//! - [`feed`]: the memory the host and the camera DLL share
//! - [`still`]: what programs see while no device sends a picture

pub mod feed;
pub mod spare;
pub mod still;
pub mod wire;
