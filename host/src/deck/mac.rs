//! What the buttons act on, on a Mac.
//!
//! None of it asks for a permission. Keys and the media keys need the one
//! for Accessibility, which the window asks for when a device is to control
//! the Mac. Without it their buttons say so.

mod programs;
mod sound;

use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGEventTapLocation};

use super::explorer::Explorer;
use super::keys::{Keyboard, Keys, Mod, Shortcuts};
use super::music::{Music, Order, Player, Playing};
use super::open::Open;
use super::pencil::{self, Pencil};
use super::sound::{Card, Sound};
use super::source::{say, Words};
use super::speakers::{self, Speakers};
use super::{Computer, Ready};
use crate::input::mac::cg::{self, CgPoster};
use crate::input::mac::current_layout::CurrentLayout;
use crate::input::mac::keys::{hid_to_kvk, modifier_flag, ModifierState};
use crate::input::mac::layout::{us_character, Held, KeyLayout, Stroke};
use crate::input::mac::{MacEvent, MacInjector};
use crate::input::InputBlocked;

pub(super) fn computer() -> Computer {
    let layout = CurrentLayout::follow();
    let same = layout.clone();
    Computer::new(ready)
        .with("sound", || Sound::new(Speakers::noting(sound::CoreAudio)))
        .with("music", || Music::new(MediaKeys))
        .with("open", || Open::new(Explorer::<programs::Mac>::new()))
        .with("keys", move || Shortcuts(PostKeys(CgPoster::new(layout))))
        .with(pencil::BY, move || Pencil(PostKeys(CgPoster::new(same))))
}

pub(super) fn microphones() -> Option<Box<dyn Card>> {
    speakers::noted(|| sound::CoreAudio)
}

pub(super) fn ready() -> Ready {
    if cg::screen_locked() {
        Ready::Locked
    } else {
        Ready::Yes
    }
}

/// Reads the permission, and never asks for it.
fn no_permission() -> Option<Words> {
    (cg::blocked() == Some(InputBlocked::NoPermission)).then(|| say("Accessibility is off"))
}

fn how_to_allow() -> Option<Words> {
    no_permission()
        .map(|_| say("Turn on Accessibility for EternalMonitor so your iPad can control this Mac."))
}

/// The keys every keyboard of a Mac has for the program that plays. macOS
/// tells other programs what plays only through a private interface, so
/// there is no title.
struct MediaKeys;

/// `NX_KEYTYPE_*` in `IOKit/hidsystem/ev_keymap.h`.
fn key_type(order: &Order) -> isize {
    match order {
        Order::PlayOrPause => 16,
        Order::Next => 17,
        Order::Back => 18,
    }
}

/// The event of one of these keys going down or up: subtype 8 of a system
/// event, with the key and its state in the first number.
fn media_event(order: &Order, down: bool) -> Option<objc2::rc::Retained<NSEvent>> {
    let state = if down { 0xA } else { 0xB };
    NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::SystemDefined,
        CGPoint { x: 0.0, y: 0.0 },
        NSEventModifierFlags(state << 8),
        0.0,
        0,
        None,
        8,
        key_type(order) << 16 | (state as isize) << 8,
        -1,
    )
}

impl Player for MediaKeys {
    fn playing(&mut self) -> Option<Playing> {
        None
    }

    fn knows(&self) -> bool {
        false
    }

    fn blocked(&self) -> Option<Words> {
        no_permission()
    }

    fn note(&self) -> Option<Words> {
        how_to_allow()
    }

    fn order(&mut self, order: Order) -> Option<bool> {
        let event = |down| media_event(&order, down)?.CGEvent();
        let (Some(down), Some(up)) = (event(true), event(false)) else {
            return Some(false);
        };
        for event in [down, up] {
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
        Some(true)
    }
}

struct PostKeys(CgPoster);

impl Keyboard for PostKeys {
    fn press(&mut self, keys: &Keys) -> bool {
        let layout = self.0.layout();
        self.0
            .post_shortcut(|held| events_with(keys, layout.as_deref(), held))
    }

    fn blocked(&self) -> Option<Words> {
        no_permission()
    }

    fn note(&self) -> Option<Words> {
        how_to_allow()
    }
}

#[cfg(test)]
fn events(keys: &Keys, layout: Option<&KeyLayout>) -> Option<Vec<MacEvent>> {
    events_with(keys, layout, 0)
}

/// The keys going down in order and up again the other way round. None when
/// this keyboard has no such key, or has it only on another shortcut.
fn events_with(
    keys: &Keys,
    layout: Option<&KeyLayout>,
    device_flags: u64,
) -> Option<Vec<MacEvent>> {
    let (key, shift, option) = match with_option(keys, layout) {
        Some(stroke) => (stroke.kvk, stroke.shift, true),
        None => {
            let (key, shift) = key_of(keys, layout)?;
            (key, shift, false)
        }
    };
    // With Shift and Command these take a picture of the screen, whatever
    // they type: 3, 4, 6 and 5.
    let adds_shift = shift && !keys.mods.contains(&Mod::Shift);
    if adds_shift && keys.mods.contains(&Mod::Cmd) && (0x14..=0x17).contains(&key) {
        return None;
    }
    let held = [
        (Mod::Ctrl, 0xe0),
        (Mod::Alt, 0xe2),
        (Mod::Shift, 0xe1),
        (Mod::Cmd, 0xe3),
    ];
    let mut state = ModifierState::default();
    let held: Vec<_> = held
        .into_iter()
        .filter(|(held, _)| {
            let typed_with = shift && *held == Mod::Shift || option && *held == Mod::Alt;
            typed_with || keys.mods.contains(held)
        })
        .filter_map(|(_, usage)| {
            // A borrowed modifier keeps its original side(s) throughout.
            // Only the shortcut's requested modifiers affect its key.
            let mut borrowed = false;
            for kvk in [usage, usage + 4].into_iter().filter_map(hid_to_kvk) {
                if modifier_flag(kvk).is_some_and(|flag| device_flags & flag & 0xffff != 0) {
                    state.update(kvk, true);
                    borrowed = true;
                }
            }
            if borrowed {
                None
            } else {
                hid_to_kvk(usage)
            }
        })
        .collect();
    let mut events = Vec::new();
    let mut edge = |kvk, down| {
        let held = state.update(kvk, down);
        let flags = state.flags_for(kvk);
        events.push(if held {
            MacEvent::FlagsChanged { kvk, down, flags }
        } else {
            MacEvent::Key { kvk, down, flags }
        });
    };
    held.iter().for_each(|kvk| edge(*kvk, true));
    edge(key, true);
    edge(key, false);
    held.iter().rev().for_each(|kvk| edge(*kvk, false));
    Some(events)
}

/// The key of a sign alone or with Shift, as `[` is in the Pencil's menu, where
/// this keyboard types it only with Option. A digit only alone: with Shift it
/// is its key.
fn with_option(keys: &Keys, layout: Option<&KeyLayout>) -> Option<Stroke> {
    if !keys.alone() {
        return None;
    }
    let (sign, layout) = (keys.character()?, layout?);
    let digit = sign.is_ascii_digit() && keys.mods.is_empty();
    if sign.is_alphanumeric() && !digit || layout.shortcut(sign, false).is_some() {
        return None;
    }
    layout.with_option(sign)
}

/// The key, and whether its character needs Shift on this keyboard.
fn key_of(keys: &Keys, layout: Option<&KeyLayout>) -> Option<(u16, bool)> {
    if let Some(number) = keys.function() {
        // Above F12 they have no order of their own.
        const REST: [u16; 8] = [0x69, 0x6b, 0x71, 0x6a, 0x40, 0x4f, 0x50, 0x5a];
        let kvk = match number {
            1..=12 => hid_to_kvk(0x3a + u16::from(number) - 1),
            _ => REST.get(usize::from(number) - 13).copied(),
        };
        return kvk.map(|kvk| (kvk, false));
    }
    let character = match keys.key.as_str() {
        "plus" => '+',
        "minus" => '-',
        named => {
            let usage = match named {
                "enter" => 0x28,
                "esc" => 0x29,
                "backspace" => 0x2a,
                "tab" => 0x2b,
                "space" => 0x2c,
                "home" => 0x4a,
                "page_up" => 0x4b,
                "delete" => 0x4c,
                "end" => 0x4d,
                "page_down" => 0x4e,
                "right" => 0x4f,
                "left" => 0x50,
                "down" => 0x51,
                "up" => 0x52,
                _ => 0,
            };
            if let Some(kvk) = hid_to_kvk(usage) {
                return Some((kvk, false));
            }
            keys.character()?.to_lowercase().next()?
        }
    };
    // A digit alone is typed, so it takes the Shift a French keyboard needs
    // for it. In a shortcut it is its key.
    if character.is_ascii_digit() && keys.mods.is_empty() {
        if let Some(stroke) = layout.and_then(|layout| layout.find(character, false)) {
            return Some((stroke.kvk, stroke.shift));
        }
    }
    let command = keys.mods.contains(&Mod::Cmd);
    let found = layout.and_then(|layout| layout.shortcut(character, command));
    if let Some((kvk, shift)) = found {
        return Some((kvk, shift == Some(true)));
    }
    // Where no key types it, macOS has shortcuts on the keys of a US
    // keyboard, unless that key is one for another sign here.
    let (kvk, shift) = [false, true].into_iter().find_map(|shift| {
        let mut usages = 0x04..=0x38;
        let usage = usages.find(|usage| us_character(*usage, shift) == Some(character))?;
        Some((hid_to_kvk(usage)?, shift))
    })?;
    let typed = layout.and_then(|layout| {
        layout.typed(
            kvk,
            Held {
                shift,
                command,
                option: false,
            },
        )
    });
    let another = typed.is_some_and(|typed| typed.is_ascii_graphic());
    (!another).then_some((kvk, shift))
}

#[cfg(test)]
mod tests {
    //! Nothing here is posted, opened or changed.
    use objc2_core_graphics::CGEventType;

    use super::*;
    use crate::input::mac::keys::{FLAG_COMMAND, FLAG_CONTROL, FLAG_SHIFT};

    fn keys(mods: &[Mod], key: &str) -> Keys {
        Keys {
            mods: mods.into(),
            key: key.into(),
        }
    }

    /// The keys that go down.
    fn pressed(keys: &Keys, layout: Option<&KeyLayout>) -> Vec<u16> {
        let events = events(keys, layout).unwrap();
        let down = events.iter().filter_map(|event| match event {
            MacEvent::Key {
                kvk, down: true, ..
            }
            | MacEvent::FlagsChanged {
                kvk, down: true, ..
            } => Some(*kvk),
            _ => None,
        });
        down.collect()
    }

    #[test]
    fn undo_never_lifts_the_devices_command_or_uses_an_unasked_for_shift() {
        let left = modifier_flag(0x37).unwrap();
        let right = modifier_flag(0x36).unwrap();
        let shift = modifier_flag(0x38).unwrap();
        for command in [left, right, left | right] {
            let undo = keys(&[Mod::Cmd], "Z");
            let key = |down| MacEvent::Key {
                kvk: 0x06,
                down,
                flags: command,
            };
            for held in [command, command | shift] {
                assert_eq!(
                    events_with(&undo, None, held).unwrap(),
                    [key(true), key(false)]
                );
            }
            let redo = keys(&[Mod::Cmd, Mod::Shift], "Z");
            let edges = events_with(&redo, None, command).unwrap();
            assert_eq!(edges.len(), 4);
            assert_eq!(
                edges[0],
                MacEvent::FlagsChanged {
                    kvk: 0x38,
                    down: true,
                    flags: command | shift
                }
            );
            assert_eq!(
                edges[3],
                MacEvent::FlagsChanged {
                    kvk: 0x38,
                    down: false,
                    flags: command
                }
            );
        }
    }

    #[test]
    fn everything_that_goes_down_comes_up_again() {
        let events = events(&keys(&[Mod::Shift, Mod::Cmd], "S"), None).unwrap();
        let (shift, command) = (FLAG_SHIFT | 0x0002, FLAG_COMMAND | 0x0008);
        let held = |kvk, down, flags| MacEvent::FlagsChanged { kvk, down, flags };
        let key = |down| MacEvent::Key {
            kvk: 0x01,
            down,
            flags: shift | command,
        };
        assert_eq!(
            events,
            [
                held(0x38, true, shift),
                held(0x37, true, shift | command),
                key(true),
                key(false),
                held(0x37, false, shift),
                held(0x38, false, 0),
            ]
        );
    }

    #[test]
    fn named_keys_are_the_macs() {
        for (id, _) in crate::deck::keys::NAMED {
            assert!(events(&keys(&[Mod::Cmd], id), None).is_some(), "{id}");
        }
        for (key, kvk) in [
            ("home", 0x73),
            ("delete", 0x75),
            ("left", 0x7b),
            ("f1", 0x7a),
        ] {
            assert_eq!(pressed(&keys(&[], key), None), [kvk], "{key}");
        }
        assert_eq!(pressed(&keys(&[Mod::Ctrl], "f13"), None), [0x3b, 0x69]);
        assert_eq!(events(&keys(&[], "f24"), None), None);
        assert_ne!(FLAG_CONTROL, 0);
    }

    /// A German keyboard has Z where a US one has Y, and + without Shift.
    #[test]
    fn a_shortcut_is_where_the_keyboard_has_it() {
        let german = KeyLayout::new(|kvk, held| match (kvk, held.shift) {
            (0x10, false) => Some('z'),
            (0x06, false) => Some('y'),
            (0x1e, false) => Some('+'),
            _ => None,
        });
        let undo = keys(&[Mod::Cmd], "Z");
        assert_eq!(pressed(&undo, None), [0x37, 0x06]);
        assert_eq!(pressed(&undo, Some(&german)), [0x37, 0x10]);
        let larger = keys(&[Mod::Cmd], "plus");
        assert_eq!(pressed(&larger, None), [0x38, 0x37, 0x18]);
        assert_eq!(pressed(&larger, Some(&german)), [0x37, 0x1e]);
        // A Russian one has no C at all without Command.
        let empty = KeyLayout::new(|_, _| None);
        let copy = keys(&[Mod::Ctrl], "C");
        assert_eq!(pressed(&copy, Some(&empty)), [0x3b, 0x08]);
    }

    /// Digits need Shift on a French keyboard, and with Shift and Command 3,
    /// 4 and 5 take a picture of the screen.
    #[test]
    fn a_shortcut_never_becomes_a_picture_of_the_screen() {
        let french = crate::input::mac::layout::tests::french();
        for (digit, kvk) in [("3", 0x14), ("4", 0x15), ("5", 0x17), ("6", 0x16)] {
            for layout in [None, Some(&french)] {
                let press = |mods| pressed(&keys(mods, digit), layout);
                assert_eq!(press(&[Mod::Cmd]), [0x37, kvk]);
                assert_eq!(press(&[Mod::Ctrl]), [0x3b, kvk]);
                // Unless that is what it is for.
                assert_eq!(press(&[Mod::Shift, Mod::Cmd]), [0x38, 0x37, kvk]);
            }
        }
        // A US keyboard has these only there.
        for sign in ["#", "$", "%", "^"] {
            assert_eq!(events(&keys(&[Mod::Cmd], sign), None), None, "{sign}");
            assert!(events(&keys(&[Mod::Ctrl], sign), None).is_some(), "{sign}");
        }
    }

    /// A French keyboard has no ~, and another sign where a US one has it.
    #[test]
    fn a_shortcut_never_becomes_another_one() {
        use crate::input::mac::layout::tests::{french, russian};
        for (sign, layout) in [("~", french()), ("[", french())] {
            assert_eq!(events(&keys(&[Mod::Cmd], sign), Some(&layout)), None);
        }
        // Russian letters are no shortcut of their own.
        let copy = keys(&[Mod::Ctrl], "C");
        assert_eq!(pressed(&copy, Some(&russian())), [0x3b, 0x08]);
    }

    /// A German keyboard has [ on the 5 and a French one on Shift and the 5,
    /// each with Option.
    #[test]
    fn a_sign_alone_is_typed_as_on_this_keyboard() {
        let german = KeyLayout::new(|kvk, held| match (kvk, held.shift, held.option) {
            (0x17, false, true) => Some('['),
            (0x16, false, true) => Some(']'),
            (0x21, false, false) => Some('ü'),
            (0x0b, false, false) => Some('b'),
            _ => None,
        });
        let french = KeyLayout::new(|kvk, held| match (kvk, held.shift, held.option) {
            (0x17, true, true) => Some('['),
            (0x17, false, true) => Some('{'),
            _ => None,
        });
        assert_eq!(pressed(&keys(&[], "["), Some(&german)), [0x3a, 0x17]);
        assert_eq!(pressed(&keys(&[], "]"), Some(&german)), [0x3a, 0x16]);
        assert_eq!(pressed(&keys(&[], "["), Some(&french)), [0x3a, 0x38, 0x17]);
        assert_eq!(pressed(&keys(&[], "B"), Some(&german)), [0x0b]);
        assert_eq!(pressed(&keys(&[], "["), None), [0x21]);
        // Shift stays where it was asked for.
        for (sign, kvk) in [("[", 0x17), ("]", 0x16)] {
            let shifted = keys(&[Mod::Shift], sign);
            assert_eq!(pressed(&shifted, Some(&german)), [0x3a, 0x38, kvk]);
        }
        let shifted = keys(&[Mod::Shift], "[");
        assert_eq!(pressed(&shifted, Some(&french)), [0x3a, 0x38, 0x17]);
        assert_eq!(pressed(&shifted, None), [0x38, 0x21]);
        // With Command it would be another shortcut.
        let shortcut = pressed(&keys(&[Mod::Cmd], "["), Some(&german));
        assert_eq!(shortcut, [0x37, 0x21]);
    }

    /// A French keyboard types its digits with Shift, and a Kazakh one with
    /// Option. In a shortcut they are their keys.
    #[test]
    fn a_digit_alone_is_typed_and_in_a_shortcut_is_its_key() {
        let french = crate::input::mac::layout::tests::french();
        let kazakh = KeyLayout::new(|kvk, held| match (kvk, held.option) {
            (0x14, true) => Some('3'),
            (0x14, false) => Some('і'),
            _ => None,
        });
        let three = keys(&[], "3");
        assert_eq!(pressed(&three, None), [0x14]);
        assert_eq!(pressed(&three, Some(&french)), [0x38, 0x14]);
        assert_eq!(pressed(&three, Some(&kazakh)), [0x3a, 0x14]);
        for (held, kvk) in [(Mod::Cmd, 0x37), (Mod::Ctrl, 0x3b), (Mod::Shift, 0x38)] {
            for layout in [None, Some(&french), Some(&kazakh)] {
                assert_eq!(pressed(&keys(&[held], "3"), layout), [kvk, 0x14]);
            }
        }
        // Down with Shift, and nothing stays down.
        let events = events(&three, Some(&french)).unwrap();
        let shift = FLAG_SHIFT | 0x0002;
        let held = |down, flags| MacEvent::FlagsChanged {
            kvk: 0x38,
            down,
            flags,
        };
        let key = |down| MacEvent::Key {
            kvk: 0x14,
            down,
            flags: shift,
        };
        let expected = [held(true, shift), key(true), key(false), held(false, 0)];
        assert_eq!(events, expected);
    }

    #[test]
    fn a_media_key_is_the_one_on_the_keyboard() {
        for (order, key) in [
            (Order::PlayOrPause, 16),
            (Order::Next, 17),
            (Order::Back, 18),
        ] {
            for (down, state) in [(true, 0xA), (false, 0xB)] {
                let event = media_event(&order, down).unwrap();
                assert_eq!(event.subtype().0, 8);
                assert_eq!(event.data1(), key << 16 | state << 8);
                let event = event.CGEvent().unwrap();
                assert_eq!(CGEvent::r#type(Some(&event)), CGEventType(14));
            }
        }
    }
}
