//! Everything here is known from watching, not from a document. If any of it
//! changes, opening the cable fails with an error and [`super::way`] goes on
//! to Apple Devices.

use std::io;

use windows::core::{w, GUID, PCWSTR};

/// Apple's driver looks for this event before it brings up the iPad's second
/// interface, so we hold one with its name while an iPad is on the cable.
pub const READY_EVENT: PCWSTR = w!("Global\\com.apple.MobileDeviceProcess.QueryMuxReady");

/// The second interface: the one apps are reached through.
pub const INTERFACE: GUID = GUID::from_u128(0x664be590_54bd_4964_8a8c_6cd1314f6dc2);

/// Behind the interface's own path, this opens its two pipes.
pub const PIPES: &str = r"\MUX1";

/// The driver that watches the event stands in the device's list of filters
/// under this name.
pub const FILTER: &str = "AppleLowerFilter";

/// Part of Apple Devices. Asking for it starts Apple's service without a
/// window.
pub const SERVICE: GUID = GUID::from_u128(0x054aa48d_7681_4c3c_9554_ae093d8798db);

/// Where Windows keeps whether Apple Devices starts with it, for this user.
pub const STARTS_WITH_WINDOWS: &str = concat!(
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion",
    r"\AppModel\SystemAppData\AppleInc.AppleDevices_nzyj5cx40ttqa",
    r"\AppleInc.AppleDevices.AppleMobileDeviceLauncher",
);

/// The first request on an open interface, with this many zeros in and out.
pub const SET_UP: (u32, usize) = (0x2200a8, 0x24);

/// Asks about the pipe whose number is in the first four bytes.
const PIPE: (u32, usize) = (0x2200a4, 0x18);

/// One of the two pipes.
#[derive(Clone, Copy, Debug)]
pub struct Pipe {
    number: u32,
    /// Its largest USB packet, in bytes.
    pub packet: usize,
}

impl Pipe {
    /// The request to read from it, to write to it, and to end both.
    pub fn read(self) -> u32 {
        0x220022 + (self.number << 2)
    }

    pub fn write(self) -> u32 {
        0x220041 + (self.number << 2)
    }

    pub fn abort(self) -> u32 {
        0x220060 + (self.number << 2)
    }
}

/// The pipe that reads and the one that writes. `request` sends one request
/// with one buffer for both directions.
pub fn pipes(
    mut request: impl FnMut(u32, &mut [u8]) -> io::Result<()>,
) -> io::Result<(Pipe, Pipe)> {
    let (mut reads, mut writes) = (None, None);
    for number in 1..=2 {
        let mut about = [0; PIPE.1];
        about[..4].copy_from_slice(&u32::to_le_bytes(number));
        request(PIPE.0, &mut about)?;
        let packet = usize::from(u16::from_le_bytes([about[4], about[5]]));
        let inwards = about[6] & 0x80 != 0;
        *(if inwards { &mut reads } else { &mut writes }) = Some(Pipe { number, packet });
    }
    match (reads, writes) {
        (Some(reads), Some(writes)) if writes.packet > 0 => Ok((reads, writes)),
        _ => Err(io::Error::other("expected one pipe in and one out")),
    }
}
