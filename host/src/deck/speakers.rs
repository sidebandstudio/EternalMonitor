//! The computer's speakers and microphones, whichever system tells of them:
//! what turns them off, and what brings them back.
//!
//! A microphone goes live only when somebody taps for it. Those turned off
//! here stay off when the program ends, and the next start still knows which
//! ones they are.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::sound::{Card, DefaultMic, Levels};

pub(super) type Device = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Output,
    Input,
}

/// What the system knows of its devices.
pub(super) trait Hal {
    /// What it is called for as long as it exists. Its number is another one
    /// each time it is connected.
    fn name(&self, device: Device) -> String;
    /// The one the computer uses.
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

/// The microphones turned off here, by name. In a file too: they stay off
/// when the program ends, and the next start is to bring back these.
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

const FILE: &str = "microphones-off.json";

fn any_noted(folder: &Path) -> bool {
    !TurnedOff::at(folder.join(FILE)).microphones.is_empty()
}

/// What this start or an earlier one turned microphones off with. None if
/// none is noted: then there is nothing to ask the devices.
pub(super) fn noted<H: Hal + 'static>(hal: impl FnOnce() -> H) -> Option<Box<dyn Card>> {
    let folder = crate::settings::app_data_dir()?;
    any_noted(&folder).then(|| Box::new(Speakers::in_folder(hal(), &folder)) as Box<dyn Card>)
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
    /// The default whose state was read immediately before a press.
    default_input: Option<Device>,
}

impl<H: Hal> Speakers<H> {
    pub fn new(hal: H) -> Self {
        Self {
            hal,
            before: HashMap::new(),
            turned_off: TurnedOff::default(),
            keep_off: true,
            seen: Vec::new(),
            default_input: None,
        }
    }

    /// Keeps which microphones it turned off beside the settings.
    pub fn noting(hal: H) -> Self {
        match crate::settings::app_data_dir() {
            Some(folder) => Self::in_folder(hal, &folder),
            None => Self::new(hal),
        }
    }

    fn in_folder(hal: H, folder: &Path) -> Self {
        Self {
            turned_off: TurnedOff::at(folder.join(FILE)),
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
    fn mic_muted(&self, microphones: &[Device]) -> Option<bool> {
        let off = |microphone: &Device| {
            self.is_off(*microphone)
                .unwrap_or_else(|| !self.is_open(*microphone))
        };
        (!microphones.is_empty()).then(|| microphones.iter().all(off))
    }

    /// One that somebody turned on since is no longer off because of this
    /// program. Off again, it is off because of them.
    fn forget_those_on(&mut self, microphones: &[Device]) {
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
    fn bring_back(&mut self, microphones: &[Device]) -> bool {
        self.keep_off = false;
        self.forget_those_on(microphones);
        let mut all = true;
        for &microphone in microphones {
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

    /// All of them or none. Those that were off before stay off either way.
    fn silence(&mut self, microphones: &[Device]) -> bool {
        if microphones.iter().any(|one| self.is_open(*one)) {
            return false;
        }
        self.forget_those_on(microphones);
        let mut on = Vec::new();
        for &microphone in microphones {
            if self.is_off(microphone) == Some(false) {
                let how = match self.hal.muted(microphone, Side::Input) {
                    Some(_) => Off::Switch,
                    None => Off::Volume(self.hal.volume(microphone, Side::Input).unwrap_or(0.0)),
                };
                on.push((microphone, self.hal.name(microphone), how));
            }
        }
        let names = on.iter().map(|(_, name, how)| (name.clone(), *how));
        self.turned_off.change(|all| all.extend(names));
        for (at, &(microphone, _, how)) in on.iter().enumerate() {
            let told = match how {
                Off::Switch => self.hal.set_muted(microphone, Side::Input, true),
                Off::Volume(_) => self.hal.set_volume(microphone, Side::Input, 0.0),
            };
            if !told || !self.soon(|it| it.is_off(microphone) == Some(true)) {
                // Whatever they say: one may only be late.
                let mut still = Vec::new();
                for (one, name, how) in &on[..=at] {
                    if !self.turn_on(*one, *how) {
                        still.push(name);
                    }
                }
                let tried = |name: &String| on.iter().any(|(_, one, _)| one == name);
                self.turned_off
                    .change(|all| all.retain(|name, _| still.contains(&name) || !tried(name)));
                return false;
            }
        }
        self.keep_off = true;
        true
    }

    fn listen(&mut self) -> bool {
        let microphones = self.hal.microphones();
        self.forget_those_on(&microphones);
        let done = if microphones.iter().any(|one| self.is_ours(*one)) {
            self.bring_back(&microphones)
        } else {
            // All were off before. Whoever presses means the one in use.
            let used = self.hal.used(Side::Input);
            used.filter(|one| self.hal.muted(*one, Side::Input) == Some(true))
                .is_some_and(|one| self.hal.set_muted(one, Side::Input, false))
        };
        done && self.soon(|it| it.mic_muted(&it.hal.microphones()) == Some(false))
    }

    /// It was turned off here, and nobody turned it on since.
    fn is_ours(&self, microphone: Device) -> bool {
        let name = self.hal.name(microphone);
        self.turned_off.microphones.contains_key(&name)
    }
}

impl<H: Hal> Card for Speakers<H> {
    fn levels(&mut self) -> Levels {
        let microphones = self.hal.microphones();
        self.forget_those_on(&microphones);
        if !self.keep_off && self.seen != microphones {
            self.bring_back(&microphones);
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
        let mic_muted = self.mic_muted(&microphones);
        self.default_input = self
            .hal
            .used(Side::Input)
            .filter(|d| microphones.contains(d));
        let default_mic = match self.default_input {
            Some(input) => match self.is_off(input) {
                Some(true) => DefaultMic::Muted,
                Some(false) => DefaultMic::On,
                None => DefaultMic::Fixed,
            },
            None => DefaultMic::Missing,
        };
        self.seen = microphones;
        Levels {
            sound,
            fixed: output.is_some() && sound.is_none(),
            mic_muted,
            mic_fixed: open,
            default_mic,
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
            self.silence(&self.hal.microphones())
        } else {
            self.listen()
        }
    }

    fn mute_default_mic(&mut self, muted: bool) -> bool {
        // Pin this press to one device. Never interpret a missing default as
        // permission to operate on a different microphone or the whole group.
        let Some(input) = self.default_input else {
            return false;
        };
        if self.hal.used(Side::Input) != Some(input) || self.is_off(input) != Some(!muted) {
            return false;
        }
        if muted {
            return self.silence(&[input]);
        }
        // bring_back also restores unplugged devices when they return.
        // Here only the current input can go live, even after a mute-all.
        let name = self.hal.name(input);
        let how =
            self.turned_off.microphones.get(&name).copied().or_else(|| {
                (self.hal.muted(input, Side::Input) == Some(true)).then_some(Off::Switch)
            });
        if !how.is_some_and(|how| self.turn_on(input, how))
            || !self.soon(|it| it.is_off(input) == Some(false))
        {
            return false;
        }
        self.forget_those_on(&[input]);
        true
    }

    fn keeps_off(&mut self) -> bool {
        let microphones = self.hal.microphones();
        self.forget_those_on(&microphones);
        microphones.iter().any(|one| self.is_ours(*one))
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
        input: Option<Device>,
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
                Side::Input => self.input.or_else(|| self.microphones.first().copied()),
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
    fn default_mic_leaves_the_other_inputs_alone_and_follows_a_change() {
        let mut sound = Sound::new(four_microphones());
        let default = "default_microphone";
        let action = Do::new("sound", default, serde_json::Value::Null);
        assert_eq!(action.touches(), "microphone");
        assert!(sound.offers()[0].offers.iter().any(|o| o.what == action));
        // A secondary input with no usable switch must not block the default.
        sound.card.hal.microphones.push(6);
        sound.card.hal.runs = Some(6);
        press(&mut sound, default, Part::Middle).unwrap();
        assert_eq!(state(&sound.card), (true, true, 0.7, 0.0));
        assert_eq!(sound.face(&action).now.says, Some(say("Muted")));
        assert_eq!(sound.levels.mic_muted, Some(false));
        assert!(sound.card.keeps_off());
        // Move the default to a device with a volume instead of a switch.
        sound.card.hal.input = Some(4);
        press(&mut sound, default, Part::Middle).unwrap();
        assert_eq!(state(&sound.card), (true, true, 0.0, 0.0));
        press(&mut sound, default, Part::Middle).unwrap();
        assert_eq!(state(&sound.card), (true, true, 0.7, 0.0));
        assert_eq!(sound.face(&action).now.says, Some(say("On")));
        sound.card.hal.input = Some(2);
        press(&mut sound, default, Part::Middle).unwrap();
        assert_eq!(state(&sound.card), (false, true, 0.7, 0.0));
        assert!(!sound.card.keeps_off());
    }

    #[test]
    fn the_default_alone_can_be_muted_in_a_list_of_windows_endpoints() {
        let mut sound = Sound::new(Speakers::new(Fake {
            microphones: vec![1, 2, 3, 4],
            names: [
                (1, "Cable".into()),
                (2, "USB".into()),
                (3, "Array".into()),
                (4, "Virtual".into()),
            ]
            .into(),
            input: Some(3),
            muted: [(1, false), (2, false), (3, false), (4, false)].into(),
            ..Fake::default()
        }));
        press(&mut sound, "default_microphone", Part::Middle).unwrap();
        assert_eq!(
            sound.card.hal.muted,
            [(1, false), (2, false), (3, true), (4, false)].into()
        );
        assert_eq!(
            sound.card.turned_off.microphones,
            [("Array".into(), Off::Switch)].into()
        );
        press(&mut sound, "default_microphone", Part::Middle).unwrap();
        assert!(sound.card.hal.muted.values().all(|off| !off));
        press(&mut sound, "microphone", Part::Middle).unwrap();
        assert!(sound.card.hal.muted.values().all(|off| *off));
    }

    #[test]
    fn a_default_change_during_a_press_cannot_unmute_the_replacement() {
        let mut speakers = four_microphones();
        assert!(speakers.mute_mic(true));
        assert_eq!(speakers.levels().default_mic, DefaultMic::Muted);
        speakers.hal.microphones.swap(0, 1);
        assert!(!speakers.mute_default_mic(false));
        assert_eq!(state(&speakers), (true, true, 0.0, 0.0));
    }

    #[test]
    fn default_unmute_does_not_authorize_a_disconnected_mic_to_come_back() {
        let mut sound = Sound::new(four_microphones());
        press(&mut sound, "microphone", Part::Middle).unwrap();
        sound.card.hal.microphones.retain(|id| *id != 4);
        press(&mut sound, "default_microphone", Part::Middle).unwrap();
        sound.card.hal.microphones.push(4);
        sound.refresh();
        assert_eq!(state(&sound.card), (false, true, 0.0, 0.0));
        assert!(sound.card.keeps_off());
    }

    #[test]
    fn an_unavailable_default_never_falls_back_to_another_input() {
        let mut sound = Sound::new(four_microphones());
        sound.card.hal.microphones.insert(0, 9);
        assert_eq!(
            press(&mut sound, "default_microphone", Part::Middle),
            Err(say("This microphone can't be turned off."))
        );
        sound.card.hal.microphones.remove(0);
        sound.card.hal.lies = Some(2);
        assert!(press(&mut sound, "default_microphone", Part::Middle).is_err());
        assert_eq!(state(&sound.card), (false, true, 0.7, 0.0));
        assert!(!sound.card.keeps_off());
        sound.card.hal.microphones.clear();
        assert_eq!(
            press(&mut sound, "default_microphone", Part::Middle),
            Err(say("No microphone"))
        );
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
    /// others are off. Whoever wants it off gets none that is on instead.
    #[test]
    fn a_try_to_turn_one_off_turns_no_other_on() {
        let mut speakers = four_microphones();
        speakers.hal.microphones.push(9);
        assert!(speakers.mute_mic(true));
        speakers.hal.runs = Some(9);
        assert!(!speakers.mute_mic(true));
        assert_eq!(state(&speakers), (true, true, 0.0, 0.0));
        // Nor does one that only says it did it.
        speakers.hal.microphones.push(7);
        speakers.hal.runs = None;
        speakers.hal.lies = Some(7);
        speakers.hal.volume.insert(7, 0.5);
        assert!(!speakers.mute_mic(true));
        assert_eq!(state(&speakers), (true, true, 0.0, 0.0));
        // On still means those that were turned off here.
        speakers.hal.microphones = vec![2, 3, 4, 5];
        assert!(speakers.mute_mic(false));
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
    fn the_microphones_an_earlier_version_turned_off_are_known() {
        let old = "tests/fixtures/old/0.4.0-beta.235/changed";
        let old = Path::new(env!("CARGO_MANIFEST_DIR")).join(old);
        assert!(any_noted(&old));
        let off = TurnedOff::at(old.join(FILE)).microphones;
        assert_eq!(off["Sample microphone"], Off::Switch);
        assert_eq!(off["Sample headset"], Off::Volume(0.5));
    }

    #[test]
    fn microphones_stay_off_after_the_end_until_somebody_wants_them_on() {
        let folder = std::env::temp_dir().join(format!("em-microphones-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let start = |hal| Speakers::in_folder(hal, &folder);
        let mut speakers = start(four_microphones().hal);
        assert!(!speakers.keeps_off() && !any_noted(&folder));
        assert!(speakers.mute_mic(true));
        assert!(any_noted(&folder));
        // However it ended: the next one leaves them off, says so, and
        // knows which ones were turned off here.
        let mut speakers = start(speakers.hal);
        for _ in 0..2 {
            assert_eq!(speakers.levels().mic_muted, Some(true));
            assert!(speakers.keeps_off());
            assert_eq!(state(&speakers), (true, true, 0.0, 0.0));
        }
        assert!(speakers.mute_mic(false));
        assert_eq!(state(&speakers), (false, true, 0.7, 0.0));
        assert!(!speakers.keeps_off() && !any_noted(&folder));
        // Turned on elsewhere, there is nothing to bring back.
        assert!(speakers.mute_mic(true));
        speakers.hal.muted.insert(2, false);
        speakers.hal.volume.insert(4, 0.6);
        assert!(!start(speakers.hal).keeps_off());
        assert!(!any_noted(&folder));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// One that is off for another reason is nobody's question.
    #[test]
    fn only_what_was_turned_off_here_is_kept_off() {
        let mut speakers = four_microphones();
        speakers.hal.microphones = vec![3, 5];
        assert_eq!(speakers.levels().mic_muted, Some(true));
        assert!(!speakers.keeps_off());
        // The headset that was turned off is away: it isn't asked about.
        let mut speakers = four_microphones();
        assert!(speakers.mute_mic(true));
        speakers.hal.microphones = vec![3, 5];
        assert!(!speakers.keeps_off());
        speakers.hal.microphones = vec![2, 3, 5];
        assert!(speakers.keeps_off());
    }
}
