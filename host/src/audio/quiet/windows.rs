//! Windows' outputs, and Windows ending the helper.

use std::ffi::OsStr;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::Duration;

use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::SetProcessShutdownParameters;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, MSG,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_ENDSESSION, WNDCLASSW,
};

use super::{Ends, Outputs, APART};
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
