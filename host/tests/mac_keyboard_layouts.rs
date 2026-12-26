//! Shortcuts from the client's on-screen keyboard on the keyboard layouts
//! macOS comes with: the key the host would press must type the character
//! asked for, by macOS's own tables. No layout is switched to, and the events
//! go to a recorder.
//!
//! Without the test harness, because macOS wants its input source calls on the
//! main thread.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::every_layout_types_what_the_shortcut_says();
    mac::letters_are_where_each_layout_has_them();
    mac::the_signs_for_a_brush_are_found_with_option();
    mac::the_layout_in_use_is_read_on_the_main_thread();
    println!("test result: ok. 4 passed");
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
    use eternal_host::input::mac::current_layout::{keyboard_type, CurrentLayout, LayoutData};
    use eternal_host::input::mac::display::DisplayBounds;
    use eternal_host::input::mac::keys::{hid_to_kvk, FLAG_COMMAND, FLAG_SHIFT};
    use eternal_host::input::mac::layout::{us_character, Held, KeyLayout};
    use eternal_host::input::mac::{MacEvent, MacInjector, MacInput, MacTarget};
    use eternal_host::input::neutral::InputIntent;
    use eternal_host::input::InputBlocked;

    /// `gestaltUSBAnsiKbd`, `...IsoKbd` and `...JapaneseKbd`: the three shapes.
    const SHAPES: [u32; 3] = [40, 41, 42];
    const LAYOUTS: [&str; 15] = [
        "US",
        "ABC",
        "French",
        "French-PC",
        "German",
        "Spanish-ISO",
        "Turkish",
        "Turkish-QWERTY-PC",
        "Russian",
        "RussianWin",
        "KANA",
        "Greek",
        "Arabic",
        "Dvorak",
        "DVORAK-QWERTYCMD",
    ];

    fn installed(name: &str) -> LayoutData {
        LayoutData::installed(&format!("com.apple.keylayout.{name}"))
            .unwrap_or_else(|| panic!("macOS has no {name} layout"))
    }

    struct Recorder {
        layout: Arc<KeyLayout>,
        posted: Vec<MacEvent>,
    }

    impl MacInjector for Recorder {
        fn blocked(&self) -> Option<InputBlocked> {
            None
        }
        fn layout(&self) -> Option<Arc<KeyLayout>> {
            Some(self.layout.clone())
        }
        fn post(&mut self, event: &MacEvent) {
            self.posted.push(event.clone());
        }
    }

    /// The key and flags for the shortcut of `usage` with `modifier` and
    /// maybe Shift held. `None` if nothing is pressed.
    fn press(
        layout: &Arc<KeyLayout>,
        modifier: u16,
        usage: u16,
        shift: bool,
    ) -> Option<(u16, u64)> {
        let mut out = Recorder {
            layout: layout.clone(),
            posted: Vec::new(),
        };
        let key = |usage, down, typed| InputIntent::Key { usage, down, typed };
        let mut intents = vec![key(modifier, true, false)];
        if shift {
            intents.push(key(0xe1, true, false));
        }
        intents.push(key(usage, true, true));
        let target = MacTarget {
            display_id: 1,
            bounds: DisplayBounds {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            scale: 1.0,
        };
        MacInput::default().deliver(&intents, Some(target), false, Instant::now(), &mut out);
        match out.posted.last() {
            Some(MacEvent::Key {
                kvk,
                down: true,
                flags,
            }) => Some((*kvk, *flags)),
            Some(MacEvent::FlagsChanged { .. }) => None,
            other => panic!("posted {other:?}"),
        }
    }

    pub fn every_layout_types_what_the_shortcut_says() {
        for name in LAYOUTS {
            let data = installed(name);
            for shape in SHAPES.into_iter().chain([keyboard_type()]) {
                let layout = Arc::new(data.key_layout(shape));
                let types = |kvk, shift, command| {
                    let option = false;
                    let held = Held {
                        shift,
                        command,
                        option,
                    };
                    data.types(kvk, held, shape)
                };
                let (mut missing, mut nothing) = (String::new(), String::new());
                for (usage, shift) in
                    (0x04..=0x38).flat_map(|usage| [(usage, false), (usage, true)])
                {
                    let Some(wanted) = us_character(usage, shift) else {
                        continue;
                    };
                    let letter_at = |kvk| {
                        types(kvk, false, true).is_some_and(|typed| typed.is_ascii_alphabetic())
                    };
                    let Some((kvk, flags)) = press(&layout, 0xe3, usage, shift) else {
                        // No key types this sign, and its US position is a
                        // letter here.
                        assert!(!wanted.is_ascii_alphabetic(), "{name} {shape} {wanted}");
                        assert!(letter_at(hid_to_kvk(usage).unwrap()));
                        assert_eq!(layout.find(wanted, true), None, "{name} {shape} {wanted}");
                        nothing.push(wanted);
                        continue;
                    };
                    assert_ne!(flags & FLAG_COMMAND, 0);
                    let shifted = flags & FLAG_SHIFT != 0;
                    if wanted.is_ascii_alphabetic() {
                        // Never another letter, and Shift as it was asked for.
                        let typed = types(kvk, false, true);
                        assert_eq!(typed, Some(wanted.to_ascii_lowercase()), "{name} {shape}");
                        assert_eq!(shifted, shift, "{name} {shape} {wanted}");
                    } else if wanted.is_ascii_digit() {
                        // Its key alone, also where typing it takes Shift.
                        assert!(!shifted, "{name} {shape} {wanted}");
                        let typed = [false, true].map(|shift| types(kvk, shift, true));
                        assert!(typed.contains(&Some(wanted)), "{name} {shape} {wanted}");
                    } else if ![types(kvk, shifted, true), types(kvk, shifted, false)]
                        .contains(&Some(wanted))
                    {
                        // No key types it with Command: the US position.
                        assert_eq!(Some(kvk), hid_to_kvk(usage), "{name} {shape} {wanted}");
                        assert_eq!(shifted, shift, "{name} {shape} {wanted}");
                        assert_eq!(layout.find(wanted, true), None, "{name} {shape} {wanted}");
                        assert!(!letter_at(kvk), "{name} {shape} {wanted}");
                        missing.push(wanted);
                    }
                }
                println!("{name}, keyboard {shape}: US position for {missing:?}, nothing for {nothing:?}");
                if name == "US" || name == "ABC" {
                    assert!(
                        nothing.is_empty() && (shape == 42 || missing.is_empty()),
                        "{name} {shape} {missing}"
                    );
                }
            }
        }
    }

    pub fn letters_are_where_each_layout_has_them() {
        const CMD: u16 = 0xe3;
        const CONTROL: u16 = 0xe0;
        let usage = |letter: char| letter as u16 - 'a' as u16 + 0x04;
        for (name, modifier, letters) in [
            ("US", CMD, [('a', 0x00), ('q', 0x0c), ('z', 0x06)]),
            ("French", CMD, [('a', 0x0c), ('q', 0x00), ('z', 0x0d)]),
            ("French", CONTROL, [('a', 0x0c), ('q', 0x00), ('z', 0x0d)]),
            ("German", CMD, [('a', 0x00), ('y', 0x06), ('z', 0x10)]),
            (
                "Turkish-QWERTY-PC",
                CMD,
                [('a', 0x00), ('i', 0x27), ('z', 0x06)],
            ),
            ("Turkish", CMD, [('a', 0x03), ('i', 0x01), ('q', 0x18)]),
            ("Russian", CMD, [('a', 0x00), ('q', 0x0c), ('z', 0x06)]),
            // No key types them without Command: the US position.
            ("Russian", CONTROL, [('a', 0x00), ('c', 0x08), ('z', 0x06)]),
            ("Arabic", CONTROL, [('a', 0x00), ('c', 0x08), ('z', 0x06)]),
            ("KANA", CMD, [('a', 0x00), ('q', 0x0c), ('z', 0x06)]),
            ("Dvorak", CMD, [('a', 0x00), ('q', 0x07), ('z', 0x2c)]),
            (
                "DVORAK-QWERTYCMD",
                CMD,
                [('a', 0x00), ('q', 0x0c), ('z', 0x06)],
            ),
            (
                "DVORAK-QWERTYCMD",
                CONTROL,
                [('a', 0x00), ('q', 0x07), ('z', 0x2c)],
            ),
        ] {
            let layout = Arc::new(installed(name).key_layout(keyboard_type()));
            for (letter, kvk) in letters {
                let found = press(&layout, modifier, usage(letter), false).map(|(kvk, _)| kvk);
                assert_eq!(found, Some(kvk), "{letter} on {name}");
            }
        }
    }

    /// `[` and `]` make a brush smaller and bigger. Where they are typed with
    /// Option, that is what is pressed.
    pub fn the_signs_for_a_brush_are_found_with_option() {
        for name in LAYOUTS {
            let data = installed(name);
            let layout = data.key_layout(keyboard_type());
            for sign in ['[', ']'] {
                let Some(stroke) = layout.with_option(sign) else {
                    continue;
                };
                let held = Held {
                    shift: stroke.shift,
                    command: false,
                    option: true,
                };
                let typed = data.types(stroke.kvk, held, keyboard_type());
                assert_eq!(typed, Some(sign), "{name}");
            }
        }
        let german = installed("German").key_layout(keyboard_type());
        let five_and_six = ['[', ']'].map(|sign| {
            assert_eq!(german.find(sign, false), None, "not without Option");
            german.with_option(sign).map(|key| (key.kvk, key.shift))
        });
        assert_eq!(five_and_six, [Some((0x17, false)), Some((0x16, false))]);
    }

    pub fn the_layout_in_use_is_read_on_the_main_thread() {
        let current = CurrentLayout::follow();
        assert!(current.get().is_none(), "read before the main thread ran");
        let until = Instant::now() + Duration::from_secs(10);
        while current.get().is_none() && Instant::now() < until {
            // SAFETY: a system constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, Duration::from_millis(50), false);
        }
        let expected = LayoutData::current().map(|data| data.key_layout(keyboard_type()));
        assert_eq!(current.get().as_deref(), expected.as_ref());
        assert!(expected.is_some(), "macOS named no layout");
    }
}
