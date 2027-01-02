//! The deck on Windows.

mod media;
mod programs;
mod sound;

use std::mem::size_of;

use crate::input::send_input::KEYBOARD;
use tracing::warn;
use windows::Win32::Foundation::{CloseHandle, LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS,
    DESKTOP_READOBJECTS, UOI_NAME,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, MapVirtualKeyExW, SendInput, ToUnicodeEx, VkKeyScanExW,
    HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_PREV_TRACK, VK_MENU, VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_RMENU, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::chord::{self, Edge};
use super::explorer::Explorer;
use super::keys::{Keyboard, Keys, Mod, Shortcuts};
use super::music::Music;
use super::open::Open;
use super::pencil::{self, Pencil};
use super::sound::{Card, Sound};
use super::source::Words;
use super::speakers::{self, Speakers};
use super::{Computer, Ready};

pub(super) fn computer() -> Computer {
    Computer::new(ready)
        .with("sound", || {
            Sound::new(Speakers::noting(sound::Endpoints::new()))
        })
        .with("music", || Music::new(media::Session::new()))
        .with("open", || Open::new(Explorer::<programs::Windows>::new()))
        .with("keys", || Shortcuts(SendKeys))
        .with(pencil::BY, || Pencil(SendKeys))
}

pub(super) fn microphones() -> Option<Box<dyn Card>> {
    speakers::noted(sound::Endpoints::new)
}

/// Windows gives the lock screen and its permission questions a desktop of
/// their own, which only Windows can read.
fn ready() -> Ready {
    if crate::power::locked() || !on_the_users_desktop() {
        Ready::Locked
    } else {
        Ready::Yes
    }
}

fn on_the_users_desktop() -> bool {
    let mut name = [0u16; 64];
    unsafe {
        let Ok(desktop) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
        else {
            return false;
        };
        let read = GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        );
        let _ = CloseDesktop(desktop);
        read.is_ok()
    }
    .then(|| String::from_utf16_lossy(&name))
    .is_some_and(|name| name.trim_end_matches('\0').eq_ignore_ascii_case("Default"))
}

/// Whether a program with this file is running.
pub(super) fn runs(file: &str) -> bool {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut more = Process32FirstW(list, &mut entry).is_ok();
        let mut found = false;
        while more && !found {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            found = name.trim_end_matches('\0').eq_ignore_ascii_case(file);
            more = Process32NextW(list, &mut entry).is_ok();
        }
        let _ = CloseHandle(list);
        found
    }
}

/// Only this user of this computer can read it again.
pub(super) fn seal(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut sealed = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &blob(bytes),
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut sealed,
        )?;
        Ok(owned(sealed))
    }
}

pub(super) fn unseal(sealed: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &blob(sealed),
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut bytes,
        )
        .ok()?;
        Some(owned(bytes))
    }
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

unsafe fn owned(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let bytes = std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec();
    let _ = LocalFree(HLOCAL(blob.pbData.cast()));
    bytes
}

struct SendKeys;

impl Keyboard for SendKeys {
    fn press(&mut self, keys: &Keys) -> bool {
        let layout = layout();
        let plain = || virtual_key(keys, layout).map(|(key, shift)| (key, shift, false));
        typed_alone(keys, layout)
            .or_else(plain)
            .or_else(|| typed_with_alt_gr(keys, layout))
            .is_some_and(|(key, shift, alt_gr)| press(&keys.mods, key, shift, alt_gr))
    }

    /// Give a persistently refused release another chance when the
    /// computer is available again.
    fn blocked(&self) -> Option<Words> {
        chord::let_go(&mut KEYBOARD.lock().owed, send);
        None
    }
}

/// Presses the key with `mods`, and with Shift and AltGr if it needs them.
/// What somebody holds already stays theirs: see [`chord`].
fn press(mods: &[Mod], key: VIRTUAL_KEY, shift: bool, alt_gr: bool) -> bool {
    let mut keyboard = KEYBOARD.lock();
    chord::let_go(&mut keyboard.owed, send);
    if !keyboard.owed.is_empty() {
        return false;
    }
    let modifiers = chord::missing(mods, shift, alt_gr, |key| {
        keyboard.held(key) || is_down(key)
    });
    let (done, left) = chord::press(&modifiers, key.0, send);
    if !left.is_empty() {
        warn!(keys = ?left, "Windows refused to let go of a shortcut's keys");
        keyboard.owed = left;
        drop(keyboard);
        chord::retry_releases(&KEYBOARD, send, std::thread::sleep);
    }
    done
}

/// Whether Windows has the key down, from whichever keyboard or program. What
/// the device holds counts from when Windows took it.
fn is_down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

fn send(edges: &[Edge]) -> usize {
    let inputs = edges
        .iter()
        .map(|(key, down)| input(VIRTUAL_KEY(*key), !down));
    let inputs: Vec<_> = inputs.collect();
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

pub(super) fn media_key(order: super::music::Order) -> bool {
    use super::music::Order;
    let key = match order {
        Order::PlayOrPause => VK_MEDIA_PLAY_PAUSE,
        Order::Next => VK_MEDIA_NEXT_TRACK,
        Order::Back => VK_MEDIA_PREV_TRACK,
    };
    press(&[], key, false, false)
}

fn input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let extended = matches!(
        key,
        VK_LEFT
            | VK_RIGHT
            | VK_UP
            | VK_DOWN
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_INSERT
            | VK_DELETE
            | VK_SNAPSHOT
            | VK_RMENU
            | VK_MEDIA_PLAY_PAUSE
            | VK_MEDIA_NEXT_TRACK
            | VK_MEDIA_PREV_TRACK
    );
    let mut flags = Default::default();
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let scan = unsafe { MapVirtualKeyExW(u32::from(key.0), MAPVK_VK_TO_VSC, layout()) };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan as u16,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// The keyboard layout of the program that gets the keys: it says where a
/// character is.
fn layout() -> HKL {
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) }
}

/// Whether the keys make a character on the keyboard as it is set now, as
/// Ctrl + Alt + Q makes an @ on a German one.
pub(super) fn types(keys: &Keys) -> bool {
    types_on(keys, layout())
}

fn types_on(keys: &Keys, layout: HKL) -> bool {
    let alt_gr = [Mod::Ctrl, Mod::Alt].iter().all(|m| keys.mods.contains(m));
    let Some((key, shift)) = virtual_key(keys, layout).filter(|_| alt_gr) else {
        return false;
    };
    let mut state = [0; 256];
    let shift = shift || keys.mods.contains(&Mod::Shift);
    for held in [VK_CONTROL, VK_MENU]
        .into_iter()
        .chain(shift.then_some(VK_SHIFT))
    {
        state[usize::from(held.0)] = 0x80;
    }
    let mut typed = [0; 8];
    // 4 leaves alone what the keyboard remembers of an accent.
    let count = unsafe {
        let scan = MapVirtualKeyExW(u32::from(key.0), MAPVK_VK_TO_VSC, layout);
        ToUnicodeEx(u32::from(key.0), scan, &state, &mut typed, 4, layout)
    };
    // Less than none is an accent that waits for its letter.
    let typed = &typed[..count.clamp(0, 8) as usize];
    count < 0 || typed.iter().any(|unit| *unit > 0x20 && *unit != 0x7F)
}

/// The key, and whether its character needs Shift.
fn virtual_key(keys: &Keys, layout: HKL) -> Option<(VIRTUAL_KEY, bool)> {
    if let Some(number) = keys.function() {
        return Some((VIRTUAL_KEY(VK_F1.0 + u16::from(number) - 1), false));
    }
    // These have a number of their own, also where the key says something
    // else: Ctrl + C is the same key on a Russian keyboard.
    if let Some(key) = keys.character().filter(char::is_ascii_alphanumeric) {
        return Some((VIRTUAL_KEY(key.to_ascii_uppercase() as u16), false));
    }
    let named = match keys.key.as_str() {
        "enter" => VK_RETURN,
        "esc" => VK_ESCAPE,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "backspace" => VK_BACK,
        "delete" => VK_DELETE,
        "insert" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "page_up" => VK_PRIOR,
        "page_down" => VK_NEXT,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "print" => VK_SNAPSHOT,
        "pause" => VK_PAUSE,
        "plus" => VK_OEM_PLUS,
        "minus" => VK_OEM_MINUS,
        _ => {
            // The capital would ask for Shift.
            let mut small = keys.character()?.to_lowercase();
            let mut unit = [0; 2];
            let [unit] = *small.next()?.encode_utf16(&mut unit) else {
                return None;
            };
            let found = unsafe { VkKeyScanExW(unit, layout) };
            // Ctrl or Alt for the character itself would change the shortcut.
            let state = found >> 8;
            if found == -1 || state & !1 != 0 {
                return None;
            }
            return Some((VIRTUAL_KEY((found & 0xFF) as u16), state & 1 != 0));
        }
    };
    Some((named, false))
}

/// A French keyboard has the 3 on Shift. Even named signs can need a
/// modifier, as with + on US keyboards. Shortcuts keep their original key.
fn typed_alone(keys: &Keys, layout: HKL) -> Option<(VIRTUAL_KEY, bool, bool)> {
    let character = match keys.key.as_str() {
        "plus" => '+',
        "minus" => '-',
        _ => keys.character().filter(char::is_ascii_digit)?,
    };
    if !keys.mods.is_empty() {
        return None;
    }
    let found = unsafe { VkKeyScanExW(character as u16, layout) };
    let state = found >> 8;
    (found != -1 && matches!(state & !1, 0 | 6)).then_some((
        VIRTUAL_KEY((found & 0xFF) as u16),
        state & 1 != 0,
        state & !1 == 6,
    ))
}

/// The key of one character alone that takes AltGr here, and whether Shift
/// too: a German keyboard has [ on the 8. Only for keys pressed as if they
/// were typed, where nothing else is held.
fn typed_with_alt_gr(keys: &Keys, layout: HKL) -> Option<(VIRTUAL_KEY, bool, bool)> {
    let mut unit = [0; 2];
    let [unit] = *keys.character()?.encode_utf16(&mut unit) else {
        return None;
    };
    let found = unsafe { VkKeyScanExW(unit, layout) };
    let state = found >> 8;
    (keys.alone() && found != -1 && state & !1 == 6).then_some((
        VIRTUAL_KEY((found & 0xFF) as u16),
        state & 1 != 0,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::source::Do;
    use super::*;

    #[test]
    fn a_secret_is_sealed_and_read_again() {
        let Ok(sealed) = seal(b"h7Kp2wQx") else {
            // Windows gives a session over SSH no key.
            println!("nothing can be sealed in this session");
            return;
        };
        assert!(!sealed.windows(8).any(|part| part == b"h7Kp2wQx"));
        assert_eq!(unseal(&sealed).unwrap(), b"h7Kp2wQx");
        assert!(unseal(b"something else").is_none());
    }

    #[test]
    fn this_test_is_a_running_program() {
        let own = std::env::current_exe().unwrap();
        assert!(runs(own.file_name().unwrap().to_str().unwrap()));
        assert!(!runs("no-such-program.exe"));
    }

    #[test]
    fn every_key_that_can_be_chosen_is_on_the_keyboard() {
        for key in super::super::keys::NAMED
            .iter()
            .map(|(id, _)| *id)
            .chain(["f1", "f24", "A", "7"])
        {
            let keys = Keys {
                mods: vec![Mod::Ctrl],
                key: key.into(),
            };
            assert!(virtual_key(&keys, layout()).is_some(), "{key}");
        }
    }

    /// Shortcuts have to work, and stay shortcuts, on every keyboard.
    #[test]
    fn other_keyboards_have_the_same_shortcuts() {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyboardLayoutList, LoadKeyboardLayoutW, UnloadKeyboardLayout, KLF_NOTELLSHELL, VK_C,
        };
        let keys = |mods: &[Mod], key: &str| Keys {
            mods: mods.into(),
            key: key.into(),
        };
        // Without a keyboard Windows takes the first it knows.
        let load = |id: &str| {
            let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
            unsafe { LoadKeyboardLayoutW(PCWSTR(id.as_ptr()), KLF_NOTELLSHELL) }
                .ok()
                .filter(|layout| layout.0 as usize & 0xFFFF == language(&id))
        };
        fn language(id: &[u16]) -> usize {
            usize::from_str_radix(&String::from_utf16_lossy(&id[4..8]), 16).unwrap()
        }
        let mut before = [HKL::default(); 32];
        unsafe { GetKeyboardLayoutList(Some(&mut before)) };
        let alt_gr = [Mod::Ctrl, Mod::Alt];
        for (id, typed) in [
            ("00000409", None),
            ("00000407", Some("Q")),
            ("0000040c", Some("0")),
            ("00000419", None),
            ("00000401", None),
            ("00000408", None),
        ] {
            let Some(layout) = load(id) else {
                println!("{id} can't be loaded in this session");
                continue;
            };
            let copy = keys(&[Mod::Ctrl], "C");
            assert_eq!(virtual_key(&copy, layout), Some((VK_C, false)), "{id}");
            assert!(!types_on(&copy, layout), "{id}");
            assert!(!types_on(&keys(&alt_gr, "f5"), layout), "{id}");
            assert!(!types_on(&keys(&alt_gr, "left"), layout), "{id}");
            if let Some(key) = typed {
                assert!(types_on(&keys(&alt_gr, key), layout), "{id}");
            }
            if !before.contains(&layout) {
                let _ = unsafe { UnloadKeyboardLayout(layout) };
            }
        }
    }

    /// The keys of the Pencil's menu are where the keyboard has them, and one
    /// that takes AltGr is typed with it: a German keyboard has [ on the 8,
    /// and Z where a US one has Y. Only a key alone gets AltGr.
    #[test]
    fn the_pencils_keys_are_found_on_other_keyboards() {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyboardLayoutList, LoadKeyboardLayoutW, UnloadKeyboardLayout, KLF_NOTELLSHELL,
        };
        let mut before = [HKL::default(); 32];
        unsafe { GetKeyboardLayoutList(Some(&mut before)) };
        for (id, language, bracket, digits_shift) in [
            ("00000409", 0x0409, None, false),
            ("00000407", 0x0407, Some(0x38), false),
            ("0000040c", 0x040C, Some(0x35), true),
        ] {
            let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
            let layout = unsafe { LoadKeyboardLayoutW(PCWSTR(id.as_ptr()), KLF_NOTELLSHELL) }
                .ok()
                .filter(|layout| layout.0 as usize & 0xFFFF == language);
            let Some(layout) = layout else {
                println!("{language:#x} can't be loaded in this session");
                continue;
            };
            let undo = Keys::main(&[], "Z");
            let z = VIRTUAL_KEY(u16::from(b'Z'));
            assert_eq!(virtual_key(&undo, layout), Some((z, false)));
            let smaller = Keys::new(&[], "[");
            let alone = typed_with_alt_gr(&smaller, layout);
            let expected = bracket.map(|key| (VIRTUAL_KEY(key), false, true));
            assert_eq!(alone, expected, "{language:#x}");
            assert_eq!(virtual_key(&smaller, layout).is_some(), bracket.is_none());
            let held = Keys::main(&[], "[");
            assert_eq!(typed_with_alt_gr(&held, layout), None);
            if language == 0x0409 {
                for (name, key, shift) in
                    [("plus", VK_OEM_PLUS, true), ("minus", VK_OEM_MINUS, false)]
                {
                    assert_eq!(
                        typed_alone(&Keys::new(&[], name), layout),
                        Some((key, shift, false))
                    );
                    assert_eq!(typed_alone(&Keys::main(&[], name), layout), None);
                }
            }
            // A digit alone is typed. In a shortcut it is its key.
            for digit in '0'..='9' {
                let key = VIRTUAL_KEY(digit as u16);
                let digit = digit.to_string();
                let typed = typed_alone(&Keys::new(&[], &digit), layout);
                assert_eq!(typed, Some((key, digits_shift, false)), "{language:#x}");
                for held in [Mod::Ctrl, Mod::Alt, Mod::Shift] {
                    let shortcut = Keys::new(&[held], &digit);
                    assert_eq!(typed_alone(&shortcut, layout), None);
                    assert_eq!(virtual_key(&shortcut, layout), Some((key, false)));
                }
            }
            if !before.contains(&layout) {
                let _ = unsafe { UnloadKeyboardLayout(layout) };
            }
        }
    }

    /// Windows would take the name of the folder for that of the program.
    #[test]
    fn a_folder_opens_nothing_beside_it() {
        let folder = programs::as_folder(std::path::Path::new(r"C:\Things\Tools"));
        assert_eq!(folder, r"C:\Things\Tools\");
        assert_eq!(programs::as_folder(std::path::Path::new(r"C:\")), r"C:\");
    }

    #[test]
    fn a_browser_that_gives_no_name_is_found_by_what_it_opens() {
        let app = programs::app_in("FirefoxURL-308046B0AF4A39CB");
        assert_eq!(app, Some("308046B0AF4A39CB"));
        assert_eq!(programs::app_in("ChromeHTML"), None);
    }

    /// Match the default endpoint to the active list by its persistent ID.
    /// The Deck read must show the switch on that input, even when the other
    /// inputs have different states. Nothing is muted, recorded or renamed.
    #[test]
    #[ignore = "reads the signed-in user's default Windows recording endpoint"]
    fn default_mic_matches_the_windows_input_without_changing_it() {
        use super::super::sound::DefaultMic;
        use super::super::speakers::{Hal, Side};

        let endpoints = sound::Endpoints::new();
        let inputs = endpoints.microphones();
        let default = endpoints.used(Side::Input).expect("a default microphone");
        assert!(inputs.contains(&default));
        let name = endpoints.name(default);
        assert!(!name.is_empty());
        assert_eq!(
            inputs
                .iter()
                .filter(|&&input| endpoints.name(input) == name)
                .count(),
            1
        );
        let state = match endpoints.muted(default, Side::Input) {
            Some(true) => DefaultMic::Muted,
            Some(false) => DefaultMic::On,
            None => DefaultMic::Fixed,
        };
        let mut card = Speakers::new(endpoints);
        assert_eq!(card.levels().default_mic, state);
        assert_eq!(card.levels().default_mic, state);
        println!(
            "Checked the Windows default among {} active inputs",
            inputs.len()
        );
    }

    /// What this computer says, and that it does what a press asks. It is put
    /// back as it was. Run it by hand, on a computer nobody uses:
    /// `cargo test -p eternal-host --lib a_real_computer -- --ignored --nocapture`.
    #[test]
    #[ignore = "changes this computer's sound for a moment"]
    fn a_real_computer_answers() {
        use super::super::music::Player;
        use super::super::open::Shell;

        println!("ready: {:?}", ready());
        let mut card = Speakers::new(sound::Endpoints::new());
        let before = card.levels();
        println!("sound: {before:?}");
        if let Some((volume, muted)) = before.sound {
            // Never louder than it was: only quieter and off, for a moment.
            let quieter = volume.saturating_sub(10);
            let changed = card.set_volume(quieter) && card.mute(true);
            let now = card.levels().sound;
            assert!(card.set_volume(volume) && card.mute(muted));
            assert!(changed);
            assert_eq!(now, Some((quieter, true)));
        }
        // The microphone and the player only when asked for.
        let all = std::env::var_os("EM_DECK_ALL").is_some();
        if let Some(muted) = before.mic_muted.filter(|_| all) {
            let changed = card.mute_mic(!muted);
            let now = card.levels().mic_muted;
            assert!(card.mute_mic(muted));
            assert!(changed);
            assert_eq!(now, Some(!muted));
        }
        assert_eq!(card.levels(), before);
        if all {
            println!("music: {:?}", media::Session::new().playing());
        }

        let mut shell = Explorer::<programs::Windows>::new();
        println!("browser: {:?}", shell.browser());
        let started = std::time::Instant::now();
        while shell.programs().1 && started.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (programs, _) = shell.programs();
        let icons = programs.iter().filter(|p| p.icon.is_some()).count();
        let (count, took) = (programs.len(), started.elapsed());
        println!("programs: {count}, with an icon: {icons}, after {took:?}");
        for program in programs.iter() {
            println!("  {} ({})", program.name, program.app);
        }
        for place in [
            "downloads",
            "documents",
            "pictures",
            "desktop",
            "music",
            "videos",
        ] {
            println!(
                "{place}: {}",
                shell.place(place).is_some_and(|p| p.is_dir())
            );
        }
    }

    /// What the Pencil's menu presses reaches a small window of this test,
    /// also with a German and a French keyboard, and leaves a held Ctrl down.
    /// Nothing is sent unless that window is in front.
    #[test]
    #[ignore = "takes the focus, in a signed-in session"]
    fn a_window_in_front_gets_the_pencils_keys() {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        use windows::core::w;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            ActivateKeyboardLayout, GetKeyState, GetKeyboardLayoutList, LoadKeyboardLayoutW,
            UnloadKeyboardLayout, KLF_NOTELLSHELL, VK_LCONTROL, VK_RCONTROL,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
            RegisterClassW, SetForegroundWindow, TranslateMessage, PM_REMOVE, WM_CHAR, WM_KEYDOWN,
            WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
        };

        use super::super::pencil::{Pencil, BY};
        use super::super::source::{Press, Source};

        /// Letters and signs as they were typed, and keys held with Ctrl.
        static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

        unsafe extern "system" fn hears(
            window: HWND,
            message: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            let down = |key: VIRTUAL_KEY| GetKeyState(i32::from(key.0)) < 0;
            let heard = match message {
                WM_CHAR if w.0 > 0x20 => char::from_u32(w.0 as u32).map(String::from),
                WM_KEYDOWN if down(VK_CONTROL) && !down(VK_MENU) => {
                    let letter = char::from_u32(w.0 as u32).filter(char::is_ascii_alphanumeric);
                    let shift = if down(VK_SHIFT) { "shift " } else { "" };
                    letter.map(|letter| format!("ctrl {shift}{letter}"))
                }
                _ => None,
            };
            HEARD.lock().unwrap().extend(heard);
            DefWindowProcW(window, message, w, l)
        }

        fn pump(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
            let started = Instant::now();
            loop {
                let mut message = Default::default();
                while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                if done() {
                    return true;
                }
                if started.elapsed() > limit {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        // Put the original layout and focus back even on a failed assertion.
        struct Restore {
            before: HWND,
            window: HWND,
            own: HKL,
            loaded: Vec<HKL>,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    let _ = ActivateKeyboardLayout(self.own, Default::default());
                    for layout in self.loaded.drain(..) {
                        let _ = UnloadKeyboardLayout(layout);
                    }
                    if GetForegroundWindow() == self.window {
                        let _ = SetForegroundWindow(self.before);
                    }
                    let _ = DestroyWindow(self.window);
                }
            }
        }
        let before = unsafe { GetForegroundWindow() };
        let mut original = [HKL::default(); 32];
        let count = unsafe { GetKeyboardLayoutList(Some(&mut original)) };
        assert!(
            (1..32).contains(&count),
            "cannot safely restore keyboard layouts"
        );
        let (window, own) = unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let class = WNDCLASSW {
                lpfnWndProc: Some(hears),
                hInstance: instance.into(),
                lpszClassName: w!("EternalMonitor pencil test"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class.lpszClassName,
                w!("EternalMonitor pencil test"),
                WS_POPUP | WS_VISIBLE,
                40,
                40,
                160,
                90,
                None,
                None,
                instance,
                None,
            );
            (window.unwrap(), GetKeyboardLayout(0))
        };
        let mut restore = Restore {
            before,
            window,
            own,
            loaded: Vec::new(),
        };
        let _ = unsafe { SetForegroundWindow(window) };
        let in_front = || unsafe { GetForegroundWindow() } == window;
        assert!(pump(Duration::from_secs(3), in_front), "not in front");

        struct Release<F: Fn()>(F);
        impl<F: Fn()> Drop for Release<F> {
            fn drop(&mut self) {
                (self.0)();
            }
        }

        // On a German keyboard Windows can synthesize Ctrl for AltGr.
        // Refuse both releases after '['. A device then presses left Ctrl
        // before the deferred Alt release reaches the desktop.
        fn alt_gr_retry(window: HWND) {
            use crate::input::{send_input::Keyboard, Injection};
            use windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_SCANCODE;

            let ctrl = VK_LCONTROL.0;
            let modifiers = chord::missing(&[], false, true, is_down);
            assert_eq!(modifiers.len(), 2, "a modifier is already down");
            let alt = modifiers[1];
            let in_front = || unsafe { GetForegroundWindow() } == window;
            assert!(in_front(), "someone uses this computer");
            let release = Release(|| {
                let mut owed = vec![0x38, alt, ctrl];
                chord::let_go(&mut owed, send);
                chord::let_go(&mut owed, send);
            });
            let mut first = true;
            let (pressed, owed) = chord::press(&modifiers, 0x38, |edges| {
                if std::mem::take(&mut first) {
                    send(&edges[..4])
                } else {
                    0
                }
            });
            assert!(pressed && owed == [alt, ctrl]);
            assert!(pump(Duration::from_secs(2), || !HEARD
                .lock()
                .unwrap()
                .is_empty()));
            assert_eq!(std::mem::take(&mut *HEARD.lock().unwrap()), ["["]);
            assert!(in_front() && is_down(ctrl));
            let mut press = input(VK_LCONTROL, false);
            unsafe {
                press.Anonymous.ki.wVk = VIRTUAL_KEY(0);
                press.Anonymous.ki.wScan = 0x1d;
                press.Anonymous.ki.dwFlags = KEYEVENTF_SCANCODE;
                assert_eq!(SendInput(&[press], size_of::<INPUT>() as i32), 1);
            }
            let mut keyboard = Keyboard::default();
            keyboard.owed = owed;
            keyboard.record(&[Injection::KeyDown {
                scan: 0x1d,
                extended: false,
            }]);
            assert_eq!(keyboard.owed, [alt]);
            chord::let_go(&mut keyboard.owed, send);
            assert!(pump(Duration::from_secs(1), || !is_down(VK_MENU.0)));
            pump(Duration::from_millis(60), || false);
            let held = is_down(ctrl);
            drop(release);
            assert!(pump(Duration::from_secs(1), || !is_down(ctrl)));
            println!("German [ with Alt {alt:#x}: left Ctrl retained = {held}");
            assert!(held);
        }

        let mut heard = Vec::new();
        for (id, german) in [
            (w!("00000409"), false),
            (w!("00000407"), true),
            (w!("0000040c"), false),
        ] {
            unsafe {
                let layout = LoadKeyboardLayoutW(id, KLF_NOTELLSHELL).unwrap();
                if !original.contains(&layout) && !restore.loaded.contains(&layout) {
                    restore.loaded.push(layout);
                }
                ActivateKeyboardLayout(layout, Default::default()).unwrap();
            }
            let mut source = Pencil(SendKeys);
            let own_keys = ["p", "3", "plus", "minus"]
                .map(|key| super::super::pencil::key(&serde_json::json!({ "key": key })).unwrap());
            let actions = ["brush", "redo", "bigger", "eraser", "smaller", "undo"];
            let actions = actions.map(|what| Do::new(BY, what, serde_json::Value::Null));
            for (n, what) in actions.into_iter().chain(own_keys).enumerate() {
                assert!(in_front(), "someone uses this computer");
                assert_eq!(source.press(&what, &Press::on(Default::default())), Ok(()));
                pump(Duration::from_secs(2), || HEARD.lock().unwrap().len() > n);
            }
            pump(Duration::from_millis(200), || false);
            heard.push(std::mem::take(&mut *HEARD.lock().unwrap()));
            if german {
                alt_gr_retry(window);
            }
        }
        // As a keyboard's Ctrl, or one that waits for the next key.
        let mut kept = Vec::new();
        for ctrl in [VK_LCONTROL, VK_RCONTROL] {
            let hold = |up| {
                let mut edge = input(ctrl, up);
                if ctrl == VK_RCONTROL {
                    unsafe { edge.Anonymous.ki.dwFlags |= KEYEVENTF_EXTENDEDKEY };
                }
                unsafe { SendInput(&[edge], size_of::<INPUT>() as i32) }
            };
            assert!(in_front(), "someone uses this computer");
            assert!(!is_down(ctrl.0), "Ctrl is already down");
            assert_eq!(hold(false), 1);
            let release = Release(|| {
                if hold(true) == 0 {
                    let _ = hold(true);
                }
            });
            assert!(pump(Duration::from_secs(1), || is_down(ctrl.0)));
            let undo = Do::new(BY, "undo", serde_json::Value::Null);
            for n in 0..2 {
                assert!(in_front(), "someone uses this computer");
                assert_eq!(
                    Pencil(SendKeys).press(&undo, &Press::on(Default::default())),
                    Ok(())
                );
                pump(Duration::from_secs(2), || HEARD.lock().unwrap().len() > n);
            }
            let still_down = is_down(ctrl.0);
            drop(release);
            assert!(pump(Duration::from_secs(1), || !is_down(ctrl.0)));
            pump(Duration::from_millis(200), || false);
            kept.push((still_down, std::mem::take(&mut *HEARD.lock().unwrap())));
        }
        drop(restore);
        println!("{heard:?}, with Ctrl held: {kept:?}");
        let expected = [
            "b",
            "ctrl shift Z",
            "]",
            "e",
            "[",
            "ctrl Z",
            "p",
            "3",
            "+",
            "-",
        ];
        assert_eq!(heard, [expected; 3]);
        for (still_down, heard) in kept {
            assert!(still_down);
            assert_eq!(heard, ["ctrl Z"; 2]);
        }
    }

    /// What needs someone signed in. It opens the calculator and leaves it
    /// open, then presses Ctrl+Shift+F24, which it takes back itself.
    #[test]
    #[ignore = "opens the calculator, in a signed-in session"]
    fn a_signed_in_computer_opens_and_presses() {
        use std::time::{Duration, Instant};

        use windows::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, MOD_CONTROL, MOD_SHIFT, VK_F24,
        };
        use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, PM_REMOVE, WM_HOTKEY};

        use super::super::open::{Shell, Target};

        fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
            let started = Instant::now();
            while !done() {
                if started.elapsed() > limit {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            true
        }

        assert_eq!(ready(), Ready::Yes);
        let sealed = seal(b"h7Kp2wQx").unwrap();
        assert_eq!(unseal(&sealed).unwrap(), b"h7Kp2wQx");
        println!("sealed: true");

        assert!(!runs("CalculatorApp.exe"), "close the calculator first");
        let before = unsafe { GetForegroundWindow() };
        let app = "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
        assert!(Explorer::<programs::Windows>::new().open(Target::Program(app)));
        let opened = within(Duration::from_secs(15), || runs("CalculatorApp.exe"));
        let front = within(Duration::from_secs(5), || {
            let now = unsafe { GetForegroundWindow() };
            !now.is_invalid() && now != before
        });
        println!("opened: {opened}, in front: {front}");

        // The thread that asked for the keys gets them, and nobody else.
        unsafe { RegisterHotKey(None, 1, MOD_CONTROL | MOD_SHIFT, VK_F24.0.into()).unwrap() };
        let keys = Keys {
            mods: vec![Mod::Ctrl, Mod::Shift],
            key: "f24".into(),
        };
        assert!(SendKeys.press(&keys));
        let came = within(Duration::from_secs(2), || {
            let mut message = Default::default();
            unsafe { PeekMessageW(&mut message, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() }
        });
        println!("keys: {came}");
        assert!(opened && front && came);
    }
}
