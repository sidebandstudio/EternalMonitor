//! The Mac's volume and its microphones, through CoreAudio. Reading and
//! setting them needs no permission: nothing is heard or recorded.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::deck::speakers::{Device, Hal, Side};

pub(super) struct CoreAudio;

/// The names of CoreAudio's properties are four letters each.
const fn four(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}
/// `kAudioObjectSystemObject`.
const SYSTEM: Device = 1;
const EVERYWHERE: u32 = four(b"glob");
/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume`: what the volume
/// keys change, whatever channels the device has.
const VOLUME: u32 = four(b"vmvc");
const MUTE: u32 = four(b"mute");
/// In dB. A microphone turned down this far records nothing but zeros.
const SILENCE: f64 = -90.0;

fn scope(side: Side) -> u32 {
    match side {
        Side::Output => four(b"outp"),
        Side::Input => four(b"inpt"),
    }
}

fn at(property: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: property,
        mScope: scope,
        mElement: 0,
    }
}

/// Numbers and nothing else, so any bytes are one.
trait Number: Copy + Default {}
impl Number for u32 {}
impl Number for f32 {}
impl Number for f64 {}
impl Number for usize {}

fn size_of_all(device: Device, mut at: AudioObjectPropertyAddress) -> u32 {
    let mut size = 0;
    // SAFETY: both pointers are valid for the call, and no qualifier is given.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device,
            NonNull::from(&mut at),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status == 0 {
        size
    } else {
        0
    }
}

/// As many as there are, up to `most`.
fn read<T: Number>(device: Device, mut at: AudioObjectPropertyAddress, most: usize) -> Vec<T> {
    let mut values = vec![T::default(); most];
    let mut size = size_of_val(values.as_slice()) as u32;
    // SAFETY: CoreAudio writes no more than `size` bytes, which `values` has,
    // and any bytes are numbers.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&mut at),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(values.as_mut_slice()).cast::<c_void>(),
        )
    };
    let count = if status == 0 {
        size as usize / size_of::<T>()
    } else {
        0
    };
    values.truncate(count);
    values
}

fn one<T: Number>(device: Device, at: AudioObjectPropertyAddress) -> Option<T> {
    read(device, at, 1).first().copied()
}

fn can_be_set(device: Device, mut at: AudioObjectPropertyAddress) -> bool {
    let mut can = 0;
    // SAFETY: both pointers are valid for the call.
    let status = unsafe {
        AudioObjectIsPropertySettable(device, NonNull::from(&mut at), NonNull::from(&mut can))
    };
    status == 0 && can != 0
}

fn set<T: Number>(device: Device, mut at: AudioObjectPropertyAddress, mut value: T) -> bool {
    // SAFETY: the value is as long as it is said to be, and outlives the call.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&mut at),
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            NonNull::from(&mut value).cast::<c_void>(),
        )
    };
    if status != 0 {
        tracing::warn!(status, "The Mac did not change its sound");
    }
    status == 0
}

impl Hal for CoreAudio {
    fn name(&self, device: Device) -> String {
        let text: Option<usize> = one(device, at(four(b"uid "), EVERYWHERE));
        let text = text.and_then(|text| NonNull::new(std::ptr::with_exposed_provenance_mut(text)));
        // SAFETY: this property is a CFString that whoever reads it releases.
        let text = text.map(|text| unsafe { CFRetained::<CFString>::from_raw(text) });
        text.map_or_else(|| format!("#{device}"), |text| text.to_string())
    }

    fn used(&self, side: Side) -> Option<Device> {
        let property = match side {
            Side::Output => four(b"dOut"),
            Side::Input => four(b"dIn "),
        };
        one(SYSTEM, at(property, EVERYWHERE)).filter(|device| *device != 0)
    }

    fn microphones(&self) -> Vec<Device> {
        let all = at(four(b"dev#"), EVERYWHERE);
        let count = size_of_all(SYSTEM, all) as usize / size_of::<Device>();
        let mut devices: Vec<Device> = read(SYSTEM, all, count);
        devices.retain(|device| {
            let streams = at(four(b"stm#"), scope(Side::Input));
            let kind: Option<u32> = one(*device, at(four(b"tran"), EVERYWHERE));
            // Programs make devices of their own, out of real ones or none.
            let made_up = [four(b"virt"), four(b"grup"), four(b"fgrp")];
            size_of_all(*device, streams) > 0 && !kind.is_some_and(|kind| made_up.contains(&kind))
        });
        devices
    }

    fn runs(&self, device: Device) -> bool {
        one(device, at(four(b"gone"), EVERYWHERE)) != Some(0u32)
    }

    fn volume(&self, device: Device, side: Side) -> Option<f32> {
        let at = at(VOLUME, scope(side));
        one(device, at).filter(|_| can_be_set(device, at))
    }

    fn set_volume(&mut self, device: Device, side: Side, volume: f32) -> bool {
        set(device, at(VOLUME, scope(side)), volume)
    }

    fn muted(&self, device: Device, side: Side) -> Option<bool> {
        let at = at(MUTE, scope(side));
        let muted: Option<u32> = one(device, at).filter(|_| can_be_set(device, at));
        muted.map(|muted| muted != 0)
    }

    fn set_muted(&mut self, device: Device, side: Side, muted: bool) -> bool {
        set(device, at(MUTE, scope(side)), u32::from(muted))
    }

    /// Its volume is one for all channels, or one for each.
    fn silent_at_zero(&self, microphone: Device) -> bool {
        let lowest = |channel: u32| {
            let range = AudioObjectPropertyAddress {
                mElement: channel,
                ..at(four(b"vdb#"), scope(Side::Input))
            };
            // The lowest and the highest.
            read::<f64>(microphone, range, 2).first().copied()
        };
        let mut channels = (1..=64).map_while(lowest).peekable();
        lowest(0).map_or_else(
            || channels.peek().is_some() && channels.all(|lowest| lowest <= SILENCE),
            |lowest| lowest <= SILENCE,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only read. A name is one the device keeps, not its number.
    #[test]
    fn the_real_microphones_have_names() {
        for microphone in CoreAudio.microphones() {
            let name = CoreAudio.name(microphone);
            assert!(!name.is_empty() && !name.starts_with('#'), "{name}");
            CoreAudio.silent_at_zero(microphone);
        }
    }
}
