//! The Mac's volume and its microphones, through CoreAudio. Reading and
//! setting them needs no permission: nothing is heard or recorded.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::time::Duration;

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData,
};
use objc2_core_foundation::{CFRetained, CFString};
use serde::{Deserialize, Serialize};

use crate::deck::sound::{Card, Levels};

type Device = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Output,
    Input,
}

/// What CoreAudio knows of its devices.
pub(super) trait Hal {
    /// What it is called for as long as it exists. Its number is another one
    /// each time it is connected.
    fn name(&self, device: Device) -> String;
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
    /// Whether a microphone hears nothing at volume 0. For many that is only
    /// the lowest one.
    fn silent_at_zero(&self, microphone: Device) -> bool;
}

/// How a microphone was turned off here, and so how it gets back.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Off {
    Switch,
    /// It was as loud as this.
    Volume(f32),
}

/// The microphones turned off here, by name. In a file too, for a program
/// that ends without a chance to bring them back.
#[derive(Default)]
struct TurnedOff {
    microphones: BTreeMap<String, Off>,
    file: Option<PathBuf>,
}

impl TurnedOff {
    fn at(file: PathBuf) -> Self {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        Self {
            microphones: serde_json::from_str(&text).unwrap_or_default(),
            file: Some(file),
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut BTreeMap<String, Off>)) {
        let before = self.microphones.clone();
        change(&mut self.microphones);
        let Some(file) = self.file.as_ref().filter(|_| self.microphones != before) else {
            return;
        };
        let text = serde_json::to_string(&self.microphones).expect("names and numbers");
        let beside = file.with_extension("json.tmp");
        let written = std::fs::write(&beside, text).and_then(|()| std::fs::rename(&beside, file));
        if let Err(error) = written {
            tracing::warn!(%error, "Could not note which microphones are off");
        }
    }
}

/// A device without a switch is turned off with its volume, as macOS does.
pub(super) struct Speakers<H: Hal> {
    hal: H,
    /// How loud speakers are when they are turned on again, by name. Only of
    /// those turned off here with their volume.
    before: HashMap<String, f32>,
    turned_off: TurnedOff,
    /// The microphones turned off here are to stay off.
    keep_off: bool,
    /// The microphones of the last look.
    seen: Vec<Device>,
}

impl<H: Hal> Speakers<H> {
    pub fn new(hal: H) -> Self {
        Self {
            hal,
            before: HashMap::new(),
            turned_off: TurnedOff::default(),
            keep_off: true,
            seen: Vec::new(),
        }
    }

    /// Keeps which microphones it turned off in `folder`.
    pub fn in_folder(hal: H, folder: &Path) -> Self {
        Self {
            turned_off: TurnedOff::at(folder.join("microphones-off.json")),
            ..Self::new(hal)
        }
    }

    /// Some devices take a moment to do what they were told.
    fn soon(&self, done: impl Fn(&Self) -> bool) -> bool {
        (0..30).any(|look| {
            if look > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            done(self)
        })
    }

    // ── Speakers ───────────────────────────────────────────────────────────

    /// The ones in use, and how loud they are if they have no switch.
    fn speakers(&self) -> Option<(Device, Option<f32>)> {
        let device = self.hal.used(Side::Output)?;
        let switch = self.hal.muted(device, Side::Output).is_some();
        let volume = || self.hal.volume(device, Side::Output);
        Some((device, if switch { None } else { volume() }))
    }

    // ── Microphones ────────────────────────────────────────────────────────

    /// None if it can't be turned off.
    fn is_off(&self, microphone: Device) -> Option<bool> {
        let side = Side::Input;
        self.hal.muted(microphone, side).or_else(|| {
            let volume = self.hal.volume(microphone, side)?;
            let silent = self.hal.silent_at_zero(microphone);
            silent.then_some(volume <= 0.0)
        })
    }

    /// One that can't be turned off counts as soon as it could be the one
    /// that is used.
    fn is_open(&self, microphone: Device) -> bool {
        self.is_off(microphone).is_none()
            && (self.hal.used(Side::Input) == Some(microphone) || self.hal.runs(microphone))
    }

    /// Whether nobody can hear anything.
    fn mic_muted(&self) -> Option<bool> {
        let microphones = self.hal.microphones();
        let off = |microphone: &Device| {
            self.is_off(*microphone)
                .unwrap_or_else(|| !self.is_open(*microphone))
        };
        (!microphones.is_empty()).then(|| microphones.iter().all(off))
    }

    /// One that somebody turned on since is no longer off because of this
    /// program. Off again, it is off because of them.
    fn forget_those_on(&mut self) {
        let microphones = self.hal.microphones();
        let on = microphones
            .iter()
            .filter(|microphone| self.is_off(**microphone) == Some(false));
        let on: Vec<_> = on.map(|microphone| self.hal.name(*microphone)).collect();
        self.turned_off
            .change(|all| all.retain(|name, _| !on.contains(name)));
    }

    fn turn_on(&mut self, microphone: Device, how: Off) -> bool {
        match how {
            Off::Switch => self.hal.set_muted(microphone, Side::Input, false),
            Off::Volume(v) => self.hal.set_volume(microphone, Side::Input, v),
        }
    }

    /// Turns on those that were turned off here, and no other. One that isn't
    /// connected now follows when it is.
    fn bring_back(&mut self) -> bool {
        self.keep_off = false;
        self.forget_those_on();
        let mut all = true;
        for microphone in self.hal.microphones() {
            let name = self.hal.name(microphone);
            let Some(how) = self.turned_off.microphones.get(&name).copied() else {
                continue;
            };
            let done = self.turn_on(microphone, how);
            if done {
                self.turned_off
                    .change(|all| all.retain(|one, _| *one != name));
            }
            all &= done;
        }
        all
    }

    /// All of them or none.
    fn silence(&mut self) -> bool {
        let microphones = self.hal.microphones();
        if microphones.iter().any(|one| self.is_open(*one)) {
            self.bring_back();
            return false;
        }
        self.forget_those_on();
        let mut on = Vec::new();
        for microphone in microphones {
            if self.is_off(microphone) == Some(false) {
                let how = match self.hal.muted(microphone, Side::Input) {
                    Some(_) => Off::Switch,
                    None => Off::Volume(self.hal.volume(microphone, Side::Input).unwrap_or(0.0)),
                };
                on.push((microphone, how));
            }
        }
        let names = on.iter().map(|(one, how)| (self.hal.name(*one), *how));
        let names: Vec<_> = names.collect();
        self.turned_off.change(|all| all.extend(names));
        for (at, &(microphone, how)) in on.iter().enumerate() {
            let told = match how {
                Off::Switch => self.hal.set_muted(microphone, Side::Input, true),
                Off::Volume(_) => self.hal.set_volume(microphone, Side::Input, 0.0),
            };
            if !told || !self.soon(|it| it.is_off(microphone) == Some(true)) {
                // Whatever they say: one may only be late.
                for (microphone, how) in &on[..=at] {
                    self.turn_on(*microphone, *how);
                }
                self.bring_back();
                return false;
            }
        }
        self.keep_off = true;
        true
    }

    fn listen(&mut self) -> bool {
        self.forget_those_on();
        let microphones = self.hal.microphones();
        let here = |one: &Device| {
            let turned_off = &self.turned_off.microphones;
            turned_off.contains_key(&self.hal.name(*one))
        };
        let done = if microphones.iter().any(here) {
            self.bring_back()
        } else {
            // All were off before. Whoever presses means the one in use.
            let used = self.hal.used(Side::Input);
            used.filter(|one| self.hal.muted(*one, Side::Input) == Some(true))
                .is_some_and(|one| self.hal.set_muted(one, Side::Input, false))
        };
        done && self.soon(|it| it.mic_muted() == Some(false))
    }
}

impl<H: Hal> Card for Speakers<H> {
    fn levels(&mut self) -> Levels {
        let microphones = self.hal.microphones();
        self.forget_those_on();
        if !self.keep_off && self.seen != microphones {
            self.bring_back();
        }
        let output = self.speakers();
        let sound = output.and_then(|(device, without_switch)| {
            let volume = self.hal.volume(device, Side::Output)?;
            let off = self.hal.muted(device, Side::Output);
            let off = off.unwrap_or(volume <= 0.0);
            let mut shown = volume;
            if without_switch.is_some() {
                let name = self.hal.name(device);
                if off {
                    shown = *self.before.get(&name).unwrap_or(&volume);
                } else {
                    // Someone turned them up: that counts from now on.
                    self.before.remove(&name);
                }
            }
            Some(((shown.clamp(0.0, 1.0) * 100.0).round() as u8, off))
        });
        let open = microphones.iter().any(|one| self.is_open(*one));
        self.seen = microphones;
        Levels {
            sound,
            fixed: output.is_some() && sound.is_none(),
            mic_muted: self.mic_muted(),
            mic_fixed: open,
        }
    }

    fn set_volume(&mut self, percent: u8) -> bool {
        let Some((device, without_switch)) = self.speakers() else {
            return false;
        };
        let volume = f32::from(percent) / 100.0;
        // Turned off with its volume, it stays off until it is turned on.
        if without_switch.is_some_and(|now| now <= 0.0) {
            if let Some(before) = self.before.get_mut(&self.hal.name(device)) {
                *before = volume;
                return true;
            }
        }
        self.hal.set_volume(device, Side::Output, volume)
    }

    /// Never louder than it was, or than somebody made it since. If that
    /// isn't known it stays as it is, and louder starts from there.
    fn mute(&mut self, muted: bool) -> bool {
        let side = Side::Output;
        let Some((device, without_switch)) = self.speakers() else {
            return false;
        };
        let Some(volume) = without_switch else {
            return self.hal.muted(device, side).is_some()
                && self.hal.set_muted(device, side, muted);
        };
        let name = self.hal.name(device);
        if muted {
            if volume > 0.0 {
                self.before.insert(name, volume);
                return self.hal.set_volume(device, side, 0.0);
            }
            return true;
        }
        let before = self.before.remove(&name).filter(|before| *before > 0.0);
        if let Some(before) = before.filter(|_| volume <= 0.0) {
            return self.hal.set_volume(device, side, before);
        }
        self.soon(|it| it.hal.volume(device, side).is_some_and(|now| now > 0.0))
    }

    fn mute_mic(&mut self, muted: bool) -> bool {
        if muted {
            self.silence()
        } else {
            self.listen()
        }
    }

    /// Without this program nobody would find what turns them on.
    fn end(&mut self) {
        self.bring_back();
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
/// In dB. A microphone turned down this far records nothing but zeros.
const SILENCE: f64 = -90.0;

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

    /// Its volume is one for all channels, or one for each.
    fn silent_at_zero(&self, microphone: Device) -> bool {
        let lowest = |channel: u32| {
            let range = AudioObjectPropertyAddress {
                mElement: channel,
                ..at(four(b"vdb#"), Side::Input.scope())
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
    use crate::deck::sound::Sound;
    use crate::deck::source::{say, Do, Part, Press, Source, Words};

    fn press(sound: &mut Sound<Speakers<Fake>>, what: &str, part: Part) -> Result<(), Words> {
        let what = Do::new("sound", what, serde_json::Value::Null);
        sound.press(&what, &Press::on(part))
    }

    /// Devices that are only here. Nothing real is changed.
    #[derive(Default)]
    struct Fake {
        output: Option<Device>,
        microphones: Vec<Device>,
        volume: HashMap<Device, f32>,
        muted: HashMap<Device, bool>,
        runs: Option<Device>,
        /// Heard also at volume 0.
        loud_at_zero: Vec<Device>,
        /// Does as if it did what it is told.
        lies: Option<Device>,
        names: HashMap<Device, String>,
        /// Every volume it was set to.
        set: Vec<f32>,
    }

    impl Hal for Fake {
        fn name(&self, device: Device) -> String {
            let name = self.names.get(&device);
            name.map_or_else(|| format!("#{device}"), String::clone)
        }
        fn silent_at_zero(&self, microphone: Device) -> bool {
            !self.loud_at_zero.contains(&microphone)
        }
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
            self.set.push(volume);
            self.lies == Some(device) || self.volume.insert(device, volume).is_some()
        }
        fn muted(&self, device: Device, _: Side) -> Option<bool> {
            self.muted.get(&device).copied()
        }
        fn set_muted(&mut self, device: Device, _: Side, muted: bool) -> bool {
            self.lies == Some(device) || self.muted.insert(device, muted).is_some()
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
    }

    #[test]
    fn nobody_knows_how_loud_speakers_were_that_were_off_before() {
        let mut speakers = output(Some(0.0), None);
        assert!(!speakers.mute(false));
        assert_eq!(speakers.levels().sound, Some((0, true)));
        let mut sound = Sound::new(speakers);
        press(&mut sound, "volume", Part::More).unwrap();
        assert_eq!(sound.levels.sound, Some((5, false)));
    }

    #[test]
    fn on_is_never_louder_than_it_was_or_than_somebody_made_it_since() {
        // Turned up at the Mac meanwhile, and down again.
        let mut speakers = output(Some(0.9), None);
        assert!(speakers.mute(true));
        speakers.hal.volume.insert(1, 0.2);
        speakers.levels();
        speakers.hal.volume.insert(1, 0.0);
        assert!(!speakers.mute(false));
        assert_eq!(speakers.levels().sound, Some((0, true)));

        // A little louder from nothing is a little, at every moment.
        let mut sound = Sound::new(output(Some(0.05), None));
        press(&mut sound, "volume", Part::Less).unwrap();
        press(&mut sound, "volume", Part::More).unwrap();
        assert_eq!(sound.levels.sound, Some((5, false)));
        assert_eq!(sound.card.hal.set, [0.0, 0.05]);

        // Off, and quieter down to nothing.
        let mut sound = Sound::new(output(Some(0.05), None));
        press(&mut sound, "volume", Part::Middle).unwrap();
        press(&mut sound, "volume", Part::Less).unwrap();
        for _ in 0..2 {
            assert!(press(&mut sound, "volume", Part::Middle).is_err());
        }
        assert!(sound.card.hal.set.iter().all(|volume| *volume == 0.0));

        // Off, then louder: from where it was, not from nothing.
        let mut sound = Sound::new(output(Some(0.4), None));
        press(&mut sound, "volume", Part::Middle).unwrap();
        press(&mut sound, "volume", Part::More).unwrap();
        assert_eq!(sound.levels.sound, Some((45, false)));
        assert_eq!(sound.card.hal.set, [0.0, 0.45]);
    }

    /// Headphones that were disconnected have another number.
    #[test]
    fn the_same_headphones_are_known_again_and_others_stay_quiet() {
        for (name, wanted) in [("phones", Some((10, false))), ("others", Some((0, true)))] {
            let mut speakers = output(Some(0.1), None);
            speakers.hal.names = [(1, "phones".into()), (7, name.into())].into();
            assert!(speakers.mute(true));
            speakers.hal.output = Some(7);
            speakers.hal.volume.insert(7, 0.0);
            speakers.mute(false);
            assert_eq!(speakers.levels().sound, wanted, "{name}");
        }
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
        let levels = speakers.levels();
        assert_eq!((levels.mic_muted, levels.mic_fixed), (Some(false), true));
        speakers.hal.runs = None;
        assert!(speakers.mute_mic(false));
        assert_eq!(speakers.hal.volume[&3], 0.8);
    }

    /// 2 and 4 are on. Somebody turned off 3 and 5 elsewhere.
    fn four_microphones() -> Speakers<Fake> {
        Speakers::new(Fake {
            microphones: vec![2, 3, 4, 5],
            muted: [(2, false), (3, true)].into(),
            volume: [(4, 0.7), (5, 0.0)].into(),
            ..Fake::default()
        })
    }

    fn state(speakers: &Speakers<Fake>) -> (bool, bool, f32, f32) {
        let Fake { muted, volume, .. } = &speakers.hal;
        (muted[&2], muted[&3], volume[&4], volume[&5])
    }

    #[test]
    fn on_brings_back_only_what_off_turned_off() {
        let mut speakers = four_microphones();
        for _ in 0..2 {
            assert!(speakers.mute_mic(true));
            assert_eq!(state(&speakers), (true, true, 0.0, 0.0));
            assert!(speakers.mute_mic(false));
            assert_eq!(state(&speakers), (false, true, 0.7, 0.0));
        }
        // Turned on at the Mac and off again: now it is off because of them.
        assert!(speakers.mute_mic(true));
        speakers.hal.muted.insert(2, false);
        speakers.levels();
        speakers.hal.muted.insert(2, true);
        assert!(speakers.mute_mic(false));
        assert_eq!(state(&speakers), (true, true, 0.7, 0.0));
        // None is off because of this program: the one in use, and no other.
        speakers.hal.volume.insert(4, 0.0);
        assert_eq!(speakers.levels().mic_muted, Some(true));
        assert!(speakers.mute_mic(false));
        assert_eq!(state(&speakers), (false, true, 0.0, 0.0));
    }

    #[test]
    fn a_microphone_that_cant_be_turned_off_changes_nothing_and_says_so() {
        // Neither a switch nor a volume; one that is heard also at 0; and one
        // that only says it did it.
        for (which, says) in [
            (9, "This microphone can't be turned off."),
            (8, "This microphone can't be turned off."),
            (7, "The computer didn't change the sound."),
        ] {
            let mut speakers = four_microphones();
            speakers.hal.microphones.insert(0, which);
            speakers.hal.volume.extend([(8, 0.0), (7, 0.5)]);
            speakers.hal.loud_at_zero = vec![8];
            speakers.hal.lies = Some(7);
            let mut sound = Sound::new(speakers);
            for _ in 0..4 {
                let pressed = press(&mut sound, "microphone", Part::Middle);
                assert_eq!(pressed, Err(say(says)));
                assert_eq!(state(&sound.card), (false, true, 0.7, 0.0));
                assert_eq!(sound.levels.mic_muted, Some(false));
            }
            assert!(sound.card.turned_off.microphones.is_empty());
        }
    }

    /// It says that it is on for longer than anyone waits.
    #[test]
    fn a_microphone_that_is_late_is_told_to_stay_on() {
        let mut speakers = four_microphones();
        speakers.hal.lies = Some(4);
        assert!(!speakers.mute_mic(true));
        assert_eq!(speakers.hal.set, [0.0, 0.7]);
        assert_eq!(state(&speakers), (false, true, 0.7, 0.0));
    }

    /// A program starts to listen to one that can't be turned off while the
    /// others are off.
    #[test]
    fn the_others_dont_stay_off_beside_one_that_is_heard_anyway() {
        let mut speakers = four_microphones();
        speakers.hal.microphones.push(9);
        assert!(speakers.mute_mic(true));
        speakers.hal.runs = Some(9);
        assert!(!speakers.mute_mic(true));
        assert_eq!(state(&speakers), (false, true, 0.7, 0.0));
    }

    #[test]
    fn a_microphone_that_was_away_is_on_again_when_it_is_back() {
        let mut speakers = four_microphones();
        speakers.hal.names = [(4, "headset".into()), (6, "headset".into())].into();
        assert!(speakers.mute_mic(true));
        speakers.hal.microphones = vec![2, 3, 5];
        assert!(speakers.mute_mic(false));
        speakers.hal.microphones.push(6);
        speakers.hal.volume.insert(6, 0.0);
        speakers.levels();
        assert_eq!(speakers.hal.volume[&6], 0.7);
    }

    #[test]
    fn no_microphone_stays_off_without_this_program() {
        let folder = std::env::temp_dir().join(format!("em-microphones-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let start = |hal| Speakers::in_folder(hal, &folder);
        let mut speakers = start(four_microphones().hal);
        assert!(speakers.mute_mic(true));
        // It crashed. The next one knows what it turned off, and leaves it
        // off until somebody wants it on.
        let mut speakers = start(speakers.hal);
        assert_eq!(speakers.levels().mic_muted, Some(true));
        assert_eq!(state(&speakers), (true, true, 0.0, 0.0));
        assert!(speakers.mute_mic(false));
        assert_eq!(state(&speakers), (false, true, 0.7, 0.0));
        // It ends as it should.
        let mut sound = Sound::new(speakers);
        press(&mut sound, "microphone", Part::Middle).unwrap();
        sound.end();
        assert_eq!(state(&sound.card), (false, true, 0.7, 0.0));
        assert!(start(sound.card.hal).turned_off.microphones.is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }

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
