//! The computer's sound and its microphone.

use serde_json::Value;

use super::source::{say, say_with, Do, Face, Group, Look, Now, Offer, Part, Press, Source, Words};

/// What one press of less or more changes, in percent.
const STEP: i32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum DefaultMic {
    #[default]
    Missing,
    Fixed,
    On,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Levels {
    /// The volume in percent and whether the sound is off. None without
    /// anything that could play it, and with [`Self::fixed`].
    pub sound: Option<(u8, bool)>,
    /// What plays the sound has a volume only of its own, as a monitor has.
    pub fixed: bool,
    /// Whether every microphone is off, so that nobody can hear anything.
    /// None without a microphone.
    pub mic_muted: Option<bool>,
    /// One that is on can't be turned off.
    pub mic_fixed: bool,
    /// Independent of the state of the other recording devices.
    pub default_mic: DefaultMic,
}

pub(crate) trait Card {
    fn levels(&mut self) -> Levels;
    fn set_volume(&mut self, percent: u8) -> bool;
    fn mute(&mut self, muted: bool) -> bool;
    /// All of them or none. Turning them on leaves alone those that were off
    /// before.
    fn mute_mic(&mut self, muted: bool) -> bool;
    /// Never fall back to muting or restoring the entire group.
    fn mute_default_mic(&mut self, _muted: bool) -> bool {
        false
    }
    /// Whether a microphone that is there is off because of this program,
    /// or of its last start. Without the program nobody would find what turns
    /// it on.
    fn keeps_off(&mut self) -> bool;
}

pub(crate) struct Sound<C> {
    pub(super) card: C,
    pub(super) levels: Levels,
}

impl<C: Card> Sound<C> {
    pub fn new(card: C) -> Self {
        Self {
            card,
            levels: Levels::default(),
        }
    }
}

fn action(what: &str) -> Do {
    Do::new("sound", what, Value::Null)
}

fn no_sound(levels: Levels) -> Words {
    if levels.fixed {
        say("Use the buttons on your monitor or speaker.")
    } else {
        say("Nothing here plays sound.")
    }
}

fn no_mic() -> Words {
    say("No microphone")
}

impl<C: Card> Source for Sound<C> {
    fn refresh(&mut self) {
        self.levels = self.card.levels();
    }

    fn offers(&mut self) -> Vec<Group> {
        let offers = ["volume", "microphone", "default_microphone", "mute"].map(|what| {
            let what = action(what);
            Offer {
                face: self.face(&what),
                what,
            }
        });
        vec![Group {
            id: "sound",
            name: say("Sound"),
            offers: offers.into(),
            searching: false,
            note: None,
        }]
    }

    fn first(&mut self) -> Vec<Do> {
        vec![action("volume"), action("microphone")]
    }

    fn face(&mut self, what: &Do) -> Face {
        let sound = match self.levels.sound {
            None => Now::new(Look::Gone, no_sound(self.levels)),
            Some((_, true)) => Now::new(Look::Muted, say("Muted")),
            Some((percent, false)) => {
                let percent = percent.to_string();
                Now::new(
                    Look::Plain,
                    say_with("{percent}%", &[("percent", &percent)]),
                )
            }
        };
        match what.what.as_str() {
            "volume" => Face {
                now: Now {
                    level: self.levels.sound.map(|(percent, _)| percent),
                    ..sound
                },
                ..Face::new("volume", say("Volume"))
            },
            "mute" => Face {
                now: sound,
                ..Face::new("muted", say("Mute the sound"))
            },
            "microphone" => Face {
                now: match self.levels.mic_muted {
                    None => Now::new(Look::Gone, no_mic()),
                    Some(true) => Now::new(Look::Muted, say("Muted")),
                    Some(false) => Now::new(Look::Plain, say("On")),
                },
                ..Face::new("microphone", say("Microphone"))
            },
            "default_microphone" => Face {
                now: match self.levels.default_mic {
                    DefaultMic::Missing => Now::new(Look::Gone, no_mic()),
                    DefaultMic::Fixed => {
                        Now::new(Look::Gone, say("This microphone can't be turned off."))
                    }
                    DefaultMic::Muted => Now::new(Look::Muted, say("Muted")),
                    DefaultMic::On => Now::new(Look::Plain, say("On")),
                },
                ..Face::new("microphone", say("Default mic"))
            },
            _ => super::unknown_face(),
        }
    }

    fn press(&mut self, what: &Do, press: &Press) -> Result<(), Words> {
        // The last look can be a while ago, or before the last press.
        self.refresh();
        let done = match (what.what.as_str(), press.part) {
            ("volume", Part::Less | Part::More) => {
                let (percent, muted) = self.levels.sound.ok_or_else(|| no_sound(self.levels))?;
                let step = if press.part == Part::More {
                    STEP
                } else {
                    -STEP
                };
                let percent = (i32::from(percent) + step).clamp(0, 100) as u8;
                // Louder is meant to be heard, but not as loud as before.
                let heard = |card: &mut C| !(muted && press.part == Part::More) || card.mute(false);
                self.card.set_volume(percent) && heard(&mut self.card)
            }
            ("volume" | "mute", _) => {
                let (_, muted) = self.levels.sound.ok_or_else(|| no_sound(self.levels))?;
                self.card.mute(!muted)
            }
            ("microphone", _) => {
                let muted = self.levels.mic_muted.ok_or_else(no_mic)?;
                let done = self.card.mute_mic(!muted);
                if !done && !muted && self.levels.mic_fixed {
                    self.refresh();
                    return Err(say("This microphone can't be turned off."));
                }
                done
            }
            ("default_microphone", _) => match self.levels.default_mic {
                DefaultMic::Missing => return Err(no_mic()),
                DefaultMic::Fixed => return Err(say("This microphone can't be turned off.")),
                DefaultMic::Muted => self.card.mute_default_mic(false),
                DefaultMic::On => self.card.mute_default_mic(true),
            },
            _ => return Err(super::unknown()),
        };
        self.refresh();
        done.then_some(())
            .ok_or_else(|| say("The computer didn't change the sound."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Levels);

    impl Card for Fake {
        fn levels(&mut self) -> Levels {
            self.0
        }
        fn set_volume(&mut self, percent: u8) -> bool {
            self.0.sound.as_mut().unwrap().0 = percent;
            true
        }
        fn mute(&mut self, muted: bool) -> bool {
            self.0.sound.as_mut().unwrap().1 = muted;
            true
        }
        fn mute_mic(&mut self, muted: bool) -> bool {
            self.0.mic_muted = Some(muted);
            true
        }
        fn keeps_off(&mut self) -> bool {
            self.0.mic_muted == Some(true)
        }
    }

    fn sound(percent: u8, muted: bool, mic_muted: Option<bool>) -> Sound<Fake> {
        let mut sound = Sound::new(Fake(Levels {
            sound: Some((percent, muted)),
            mic_muted,
            ..Levels::default()
        }));
        sound.refresh();
        sound
    }

    #[test]
    fn volume_moves_in_steps_and_stops_at_the_ends() {
        let mut sound = sound(93, false, None);
        for (part, percent) in [(Part::More, 98), (Part::More, 100), (Part::Less, 95)] {
            sound.press(&action("volume"), &Press::on(part)).unwrap();
            assert_eq!(sound.levels.sound, Some((percent, false)));
        }
        assert_eq!(sound.face(&action("volume")).now.level, Some(95));
    }

    #[test]
    fn louder_turns_the_sound_on_and_quieter_leaves_it_off() {
        let mut sound = sound(40, true, None);
        sound
            .press(&action("volume"), &Press::on(Part::Less))
            .unwrap();
        assert_eq!(sound.levels.sound, Some((35, true)));
        assert_eq!(sound.face(&action("volume")).now.says, Some(say("Muted")));
        sound
            .press(&action("volume"), &Press::on(Part::More))
            .unwrap();
        assert_eq!(sound.levels.sound, Some((40, false)));
        sound
            .press(&action("volume"), &Press::on(Part::Middle))
            .unwrap();
        assert_eq!(sound.levels.sound, Some((40, true)));
    }

    #[test]
    fn the_microphone_says_what_is_true() {
        let mut sound = sound(40, false, Some(false));
        let mic = action("microphone");
        assert_eq!(sound.face(&mic).now.look, Look::Plain);
        sound.press(&mic, &Press::on(Part::Middle)).unwrap();
        assert_eq!(sound.face(&mic).now.look, Look::Muted);
        // Someone turned it on elsewhere.
        sound.card.0.mic_muted = Some(false);
        sound.refresh();
        assert_eq!(sound.face(&mic).now.says, Some(say("On")));
        sound.card.0.mic_muted = None;
        assert_eq!(sound.press(&mic, &Press::on(Part::Middle)), Err(no_mic()));
    }

    #[test]
    fn a_monitor_with_its_own_volume_is_not_called_missing() {
        let mut sound = Sound::new(Fake(Levels::default()));
        let mute = action("mute");
        for (fixed, says) in [
            (false, "Nothing here plays sound."),
            (true, "Use the buttons on your monitor or speaker."),
        ] {
            sound.card.0.fixed = fixed;
            sound.refresh();
            assert_eq!(sound.face(&mute).now.says, Some(say(says)));
            let pressed = sound.press(&mute, &Press::on(Part::Middle));
            assert_eq!(pressed, Err(say(says)));
        }
    }
}
