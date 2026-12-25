//! Windows' outputs, and Windows ending the helper.

use std::ffi::OsStr;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::Duration;

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegFlushKey, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
};
use windows::Win32::System::Threading::SetProcessShutdownParameters;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, MSG,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_ENDSESSION, WNDCLASSW,
};

use super::{Ends, Outputs, APART, PLAY_ARG};
use crate::audio::wasapi::device_id;

/// Windows asks programs with a higher number first. The app has 0x280.
const BEFORE_THE_APP: u32 = 0x300;
/// Windows waits about five seconds for an answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

/// The same helper again, which isn't the app's child: whoever started it is
/// gone at once. It has the app's pipes.
pub(super) fn start_apart(arg: &OsStr) -> std::io::Result<()> {
    Command::new(std::env::current_exe()?)
        .args([arg, APART.as_ref()])
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

/// What Windows starts once at the next sign-in, and forgets then.
const ONCE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce");

/// Whether Windows starts [`PLAY_ARG`] at the next sign-in, for someone who
/// doesn't start the app then.
pub(super) fn play_at_sign_in(on: bool) {
    if let Err(error) = play_from(ONCE, on) {
        tracing::warn!(%error, "The next sign-in doesn't know what is silent");
    }
}

fn play_from(key: PCWSTR, on: bool) -> std::io::Result<()> {
    let name = w!("EternalMonitor sound");
    // SAFETY: the names are NUL-terminated, and the size is the command's.
    let status = unsafe {
        if on {
            let exe = std::env::current_exe()?;
            let command = HSTRING::from(format!("\"{}\" {PLAY_ARG}", exe.display()));
            let size = (command.len() + 1) * size_of::<u16>();
            let data = command.as_ptr().cast();
            let set = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                REG_SZ.0,
                Some(data),
                size as u32,
            );
            // A power cut may be next.
            let _ = RegFlushKey(HKEY_CURRENT_USER);
            set
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name)
        }
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        ERROR_FILE_NOT_FOUND if !on => Ok(()),
        status => Err(std::io::Error::from_raw_os_error(status.0 as i32)),
    }
}

/// This PC's outputs, by the id Windows keeps for each. Every one of them has
/// a mute, so its volume is only read.
pub(super) struct Endpoints(IMMDeviceEnumerator);

impl Endpoints {
    /// On the thread that uses it.
    pub fn new() -> Option<Self> {
        // SAFETY: the apartment lasts as long as the process.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        }
        .ok()
        .map(Self)
    }

    fn find(&self, output: &str) -> Result<IMMDevice> {
        // SAFETY: the text outlives the call.
        unsafe { self.0.GetDevice(&HSTRING::from(output)) }
    }

    fn control<T>(
        &self,
        output: &str,
        ask: impl FnOnce(&IAudioEndpointVolume) -> Result<T>,
    ) -> Option<T> {
        // SAFETY: a plain activation, without parameters.
        let control = unsafe { self.find(output).ok()?.Activate(CLSCTX_ALL, None) };
        ask(&control.ok()?).ok()
    }
}

impl Outputs for Endpoints {
    fn current(&self) -> Option<String> {
        // SAFETY: asks for a device and its id.
        let device = unsafe { self.0.GetDefaultAudioEndpoint(eRender, eConsole) };
        device_id(&device.ok()?).ok()
    }

    fn is_there(&self, output: &str) -> bool {
        // SAFETY: asks for a number.
        let state = self
            .find(output)
            .and_then(|device| unsafe { device.GetState() });
        state.is_ok_and(|state| state == DEVICE_STATE_ACTIVE)
    }

    fn mute(&self, output: &str) -> Option<bool> {
        // SAFETY: asks for a number.
        self.control(output, |it| unsafe { it.GetMute() })
            .map(|mute| mute.as_bool())
    }

    fn volume(&self, output: &str) -> Option<f32> {
        // SAFETY: asks for a number.
        self.control(output, |it| unsafe { it.GetMasterVolumeLevelScalar() })
    }

    fn set_mute(&self, output: &str, mute: bool) -> bool {
        // SAFETY: nobody is named as the one who changes it.
        self.control(output, |it| unsafe { it.SetMute(mute, std::ptr::null()) })
            .is_some()
    }

    fn set_volume(&self, _: &str, _: f32) -> bool {
        false
    }
}

static ENDS: OnceLock<Sender<Ends>> = OnceLock::new();

/// Tells `ends` when Windows signs out or shuts down, or an installer needs
/// this program's file.
pub(super) fn watch(ends: Sender<Ends>) {
    let _ = ENDS.set(ends);
    std::thread::spawn(|| {
        // SAFETY: a window of this thread, which lives as long as the process.
        unsafe {
            let _ = SetProcessShutdownParameters(BEFORE_THE_APP, 0);
            let Ok(module) = GetModuleHandleW(None) else {
                return;
            };
            let instance: HINSTANCE = module.into();
            let class = w!("EternalMonitorQuiet");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
            // Hidden, but not message-only: those aren't told.
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                class,
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                instance,
                None,
            );
            if window.is_err() {
                return;
            }
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
            }
        }
    });
}

unsafe extern "system" fn window_proc(
    window: HWND,
    kind: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ends = kind == WM_CLOSE || kind == WM_ENDSESSION && wparam.0 != 0;
    if !ends {
        return DefWindowProcW(window, kind, wparam, lparam);
    }
    let (answer, answered) = mpsc::channel();
    if let Some(ends) = ENDS.get() {
        let _ = ends.send(Ends::Now(answer));
        // Windows may end this process as soon as this returns.
        let _ = answered.recv_timeout(ANSWER_WITHIN);
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{RegDeleteTreeW, RegGetValueW, RRF_RT_REG_SZ};

    #[test]
    fn the_next_sign_in_starts_this_program_and_only_while_it_should() {
        const KEY: PCWSTR = w!("Software\\EternalMonitor-Test-Sound");
        let command = || {
            let mut text = [0u16; 1024];
            let mut size = size_of_val(&text) as u32;
            // SAFETY: the names are NUL-terminated, and the size is the buffer's.
            let read = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    w!("EternalMonitor sound"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(text.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            (read == ERROR_SUCCESS)
                .then(|| String::from_utf16_lossy(&text[..size as usize / 2 - 1]))
        };
        play_from(KEY, false).unwrap();
        play_from(KEY, true).unwrap();
        let exe = std::env::current_exe().unwrap();
        let expected = format!("\"{}\" --let-this-computer-play", exe.display());
        assert_eq!(command(), Some(expected));
        play_from(KEY, false).unwrap();
        assert_eq!(command(), None);
        // SAFETY: this test's own key.
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, KEY) };
    }
}
