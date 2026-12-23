//! The camera of an iPad or iPhone, for the programs on a Windows 11 PC.
//!
//! - [`wire`]: the messages between the device and the host
//! - [`feed`]: the memory the host and the camera DLL share

pub mod feed;
pub mod wire;
