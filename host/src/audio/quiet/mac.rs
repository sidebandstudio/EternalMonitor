//! A Mac's outputs, from CoreAudio.

use std::ffi::c_void;

use super::Outputs;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

const SYSTEM: u32 = 1;
const GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const OUTPUT: u32 = u32::from_be_bytes(*b"outp");
const DEFAULT_OUTPUT: u32 = u32::from_be_bytes(*b"dOut");
const DEVICES: u32 = u32::from_be_bytes(*b"dev#");
const UID: u32 = u32::from_be_bytes(*b"uid ");
const MUTE: u32 = u32::from_be_bytes(*b"mute");
/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume`: one volume, also
/// for outputs that only have one per channel.
const VOLUME: u32 = u32::from_be_bytes(*b"vmvc");

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
}

// Its main volume belongs to this framework.
#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {}

/// One property of `object`. `T` must be what CoreAudio keeps there.
unsafe fn get<T: Default>(object: u32, selector: u32, scope: u32) -> Option<T> {
    let address = Address {
        selector,
        scope,
        element: 0,
    };
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let status = AudioObjectGetPropertyData(
        object,
        &address,
        0,
        std::ptr::null(),
        &mut size,
        (&mut value as *mut T).cast(),
    );
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

/// As [`get`]; false if the output can't be set.
unsafe fn set<T>(object: u32, selector: u32, value: T) -> bool {
    let address = Address {
        selector,
        scope: OUTPUT,
        element: 0,
    };
    AudioObjectSetPropertyData(
        object,
        &address,
        0,
        std::ptr::null(),
        size_of::<T>() as u32,
        (&value as *const T).cast(),
    ) == 0
}

pub(super) struct CoreAudio;

impl CoreAudio {
    fn devices() -> Vec<u32> {
        let address = Address {
            selector: DEVICES,
            scope: GLOBAL,
            element: 0,
        };
        let mut size = 0;
        // SAFETY: the list is read into a buffer of the size CoreAudio named.
        unsafe {
            if AudioObjectGetPropertyDataSize(SYSTEM, &address, 0, std::ptr::null(), &mut size) != 0
            {
                return Vec::new();
            }
            let mut devices = vec![0u32; size as usize / 4];
            size = devices.len() as u32 * 4;
            if AudioObjectGetPropertyData(
                SYSTEM,
                &address,
                0,
                std::ptr::null(),
                &mut size,
                devices.as_mut_ptr().cast(),
            ) != 0
            {
                return Vec::new();
            }
            devices.truncate(size as usize / 4);
            devices
        }
    }

    /// A device's name for good: its number changes when it comes back.
    fn uid(device: u32) -> Option<String> {
        use objc2_core_foundation::{CFRetained, CFString};
        // SAFETY: a CFString the caller owns.
        unsafe {
            let uid = get::<usize>(device, UID, GLOBAL)? as *mut CFString;
            let uid = CFRetained::from_raw(std::ptr::NonNull::new(uid)?);
            Some(uid.to_string())
        }
    }

    fn find(output: &str) -> Option<u32> {
        Self::devices()
            .into_iter()
            .find(|device| Self::uid(*device).as_deref() == Some(output))
    }
}

impl Outputs for CoreAudio {
    fn current(&self) -> Option<String> {
        // SAFETY: a device number.
        let device = unsafe { get::<u32>(SYSTEM, DEFAULT_OUTPUT, GLOBAL) }?;
        (device != 0).then(|| Self::uid(device))?
    }

    fn is_there(&self, output: &str) -> bool {
        Self::find(output).is_some()
    }

    fn mute(&self, output: &str) -> Option<bool> {
        // SAFETY: a mute is a u32.
        unsafe { get::<u32>(Self::find(output)?, MUTE, OUTPUT) }.map(|mute| mute != 0)
    }

    fn volume(&self, output: &str) -> Option<f32> {
        // SAFETY: a volume is an f32.
        unsafe { get(Self::find(output)?, VOLUME, OUTPUT) }
    }

    fn set_mute(&self, output: &str, mute: bool) -> bool {
        // SAFETY: as in `mute`.
        Self::find(output).is_some_and(|device| unsafe { set(device, MUTE, u32::from(mute)) })
    }

    fn set_volume(&self, output: &str, volume: f32) -> bool {
        // SAFETY: as in `volume`.
        Self::find(output).is_some_and(|device| unsafe { set(device, VOLUME, volume) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reads this Mac's outputs.
    #[test]
    fn this_macs_outputs_can_be_read() {
        let Some(output) = CoreAudio.current() else {
            return;
        };
        assert!(CoreAudio.is_there(&output));
        assert!(!CoreAudio.is_there("no such output"));
        assert_eq!(CoreAudio.mute("no such output"), None);
        assert_eq!(CoreAudio.volume("no such output"), None);
    }
}
