//! The Mac's volume and its microphones, through CoreAudio. Reading and
//! setting them needs no permission: nothing is heard or recorded.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData,
};

use crate::deck::sound::{Card, Levels};

type Device = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Output,
    Input,
}

/// What CoreAudio knows of its devices.
pub(super) trait Hal {
    /// The one the Mac uses.
    fn used(&self, side: Side) -> Option<Device>;
    /// Every real one that records.
    fn microphones(&self) -> Vec<Device>;
    /// Whether any program records with it now.
    fn runs(&self, device: Device) -> bool;
    /// 0 to 1. None if it can't be set.
    fn volume(&self, device: Device, side: Side) -> Option<f32>;
    fn set_volume(&mut self, device: Device, side: Side, volume: f32) -> bool;
    /// None if it has no switch.
    fn muted(&self, device: Device, side: Side) -> Option<bool>;
    fn set_muted(&mut self, device: Device, side: Side, muted: bool) -> bool;
}

/// A device without a switch is turned off with its volume, as macOS does.
pub(super) struct Speakers<H> {
    hal: H,
    /// The volume of each one turned off that way.
    before: HashMap<(Device, Side), f32>,
}

/// For one that was turned off before this program started.
const AGAIN: f32 = 0.5;

impl<H: Hal> Speakers<H> {
    pub fn new(hal: H) -> Self {
        Self {
            hal,
            before: HashMap::new(),
        }
    }

    /// None if it can't be turned off.
    fn is_off(&self, device: Device, side: Side) -> Option<bool> {
        let silent = || self.hal.volume(device, side).map(|volume| volume <= 0.0);
        self.hal.muted(device, side).or_else(silent)
    }

    fn turn(&mut self, device: Device, side: Side, off: bool) -> bool {
        if self.hal.muted(device, side).is_some() {
            return self.hal.set_muted(device, side, off);
        }
        let Some(volume) = self.hal.volume(device, side) else {
            return false;
        };
        if off == (volume <= 0.0) {
            return true;
        }
        let volume = if off {
            self.before.insert((device, side), volume);
            0.0
        } else {
            self.before.remove(&(device, side)).unwrap_or(AGAIN)
        };
        self.hal.set_volume(device, side, volume)
    }

    /// Whether nobody can hear anything. One that can't be turned off counts
    /// as soon as it could be the one that is used.
    fn mic_muted(&self) -> Option<bool> {
        let used = self.hal.used(Side::Input);
        let microphones = self.hal.microphones();
        let off = |device: &Device| {
            self.is_off(*device, Side::Input)
                .unwrap_or_else(|| used != Some(*device) && !self.hal.runs(*device))
        };
        (!microphones.is_empty()).then(|| microphones.iter().all(off))
    }
}

impl<H: Hal> Card for Speakers<H> {
    fn levels(&mut self) -> Levels {
        let output = self.hal.used(Side::Output);
        let sound = output.and_then(|device| {
            let volume = self.hal.volume(device, Side::Output)?;
            let off = self.is_off(device, Side::Output)?;
            let before = self.before.get(&(device, Side::Output));
            let shown = before.filter(|_| volume <= 0.0).unwrap_or(&volume);
            Some(((shown.clamp(0.0, 1.0) * 100.0).round() as u8, off))
        });
        Levels {
            sound,
            fixed: output.is_some() && sound.is_none(),
            mic_muted: self.mic_muted(),
        }
    }

    fn set_volume(&mut self, percent: u8) -> bool {
        let Some(device) = self.hal.used(Side::Output) else {
            return false;
        };
        let volume = f32::from(percent) / 100.0;
        let side = Side::Output;
        // Turned off with its volume, it stays off until it is turned on.
        if self.hal.volume(device, side).is_some_and(|v| v <= 0.0) {
            if let Some(before) = self.before.get_mut(&(device, side)) {
                *before = volume;
                return true;
            }
        }
        self.hal.set_volume(device, side, volume)
    }

    fn mute(&mut self, muted: bool) -> bool {
        let output = self.hal.used(Side::Output);
        output.is_some_and(|device| self.turn(device, Side::Output, muted))
    }

    fn mute_mic(&mut self, muted: bool) -> bool {
        for device in self.hal.microphones() {
            self.turn(device, Side::Input, muted);
        }
        self.mic_muted() == Some(muted)
    }
}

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

impl Side {
    fn scope(self) -> u32 {
        match self {
            Self::Output => four(b"outp"),
            Self::Input => four(b"inpt"),
        }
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
            let streams = at(four(b"stm#"), Side::Input.scope());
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
        let at = at(VOLUME, side.scope());
        one(device, at).filter(|_| can_be_set(device, at))
    }

    fn set_volume(&mut self, device: Device, side: Side, volume: f32) -> bool {
        set(device, at(VOLUME, side.scope()), volume)
    }

    fn muted(&self, device: Device, side: Side) -> Option<bool> {
        let at = at(MUTE, side.scope());
        let muted: Option<u32> = one(device, at).filter(|_| can_be_set(device, at));
        muted.map(|muted| muted != 0)
    }

    fn set_muted(&mut self, device: Device, side: Side, muted: bool) -> bool {
        set(device, at(MUTE, side.scope()), u32::from(muted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Devices that are only here. Nothing real is read or changed.
    #[derive(Default)]
    struct Fake {
        output: Option<Device>,
        microphones: Vec<Device>,
        volume: HashMap<Device, f32>,
        muted: HashMap<Device, bool>,
        runs: Option<Device>,
    }

    impl Hal for Fake {
        fn used(&self, side: Side) -> Option<Device> {
            match side {
                Side::Output => self.output,
                Side::Input => self.microphones.first().copied(),
            }
        }
        fn microphones(&self) -> Vec<Device> {
            self.microphones.clone()
        }
        fn runs(&self, device: Device) -> bool {
            self.runs == Some(device)
        }
        fn volume(&self, device: Device, _: Side) -> Option<f32> {
            self.volume.get(&device).copied()
        }
        fn set_volume(&mut self, device: Device, _: Side, volume: f32) -> bool {
            self.volume.insert(device, volume).is_some()
        }
        fn muted(&self, device: Device, _: Side) -> Option<bool> {
            self.muted.get(&device).copied()
        }
        fn set_muted(&mut self, device: Device, _: Side, muted: bool) -> bool {
            self.muted.insert(device, muted).is_some()
        }
    }

    fn output(volume: Option<f32>, muted: Option<bool>) -> Speakers<Fake> {
        Speakers::new(Fake {
            output: Some(1),
            volume: volume.map(|volume| (1, volume)).into_iter().collect(),
            muted: muted.map(|muted| (1, muted)).into_iter().collect(),
            ..Fake::default()
        })
    }

    #[test]
    fn speakers_with_a_switch_keep_their_volume() {
        let mut speakers = output(Some(0.6), Some(false));
        assert_eq!(speakers.levels().sound, Some((60, false)));
        assert!(speakers.mute(true));
        assert_eq!(speakers.levels().sound, Some((60, true)));
        assert!(speakers.set_volume(55));
        assert_eq!(speakers.levels().sound, Some((55, true)));
    }

    #[test]
    fn speakers_without_one_are_as_loud_as_before_when_they_are_back() {
        let mut speakers = output(Some(0.6), None);
        assert!(speakers.mute(true));
        assert_eq!(speakers.hal.volume[&1], 0.0);
        assert_eq!(speakers.levels().sound, Some((60, true)));
        // Quieter, and still off.
        assert!(speakers.set_volume(55));
        assert_eq!(speakers.hal.volume[&1], 0.0);
        assert!(speakers.mute(false));
        assert_eq!(speakers.levels().sound, Some((55, false)));
        // Someone turned them up at the Mac meanwhile: that counts.
        speakers.mute(true);
        speakers.hal.volume.insert(1, 0.3);
        assert_eq!(speakers.levels().sound, Some((30, false)));
        // They were off before anyone asked.
        let mut speakers = output(Some(0.0), None);
        assert!(speakers.mute(false));
        assert_eq!(speakers.levels().sound, Some((50, false)));
    }

    #[test]
    fn a_monitor_has_its_own_volume() {
        let levels = output(None, None).levels();
        assert_eq!((levels.sound, levels.fixed), (None, true));
        let levels = Speakers::new(Fake::default()).levels();
        assert_eq!((levels.sound, levels.fixed), (None, false));
        assert_eq!(levels.mic_muted, None);
    }

    #[test]
    fn the_microphone_is_off_when_nobody_can_hear_anything() {
        let mut speakers = Speakers::new(Fake {
            microphones: vec![2, 3, 4],
            volume: [(3, 0.8)].into(),
            muted: [(2, false)].into(),
            ..Fake::default()
        });
        assert_eq!(speakers.levels().mic_muted, Some(false));
        assert!(speakers.mute_mic(true));
        assert!(speakers.hal.muted[&2]);
        assert_eq!(speakers.hal.volume[&3], 0.0);
        // The third can't be turned off, and a program listens to it.
        speakers.hal.runs = Some(4);
        assert_eq!(speakers.levels().mic_muted, Some(false));
        assert!(!speakers.mute_mic(true));
        speakers.hal.runs = None;
        assert!(speakers.mute_mic(false));
        assert_eq!(speakers.hal.volume[&3], 0.8);
    }
}
