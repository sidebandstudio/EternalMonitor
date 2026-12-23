use windows::core::Result;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::deck::sound::{Card, Levels};

/// The speakers Windows uses, and every microphone that is there: a program
/// can listen to another than Windows' own choice.
pub(super) struct Endpoints {
    list: Option<IMMDeviceEnumerator>,
    /// The microphones turned off here. Turning it on again leaves alone
    /// those that were off before.
    muted_here: Vec<String>,
}

impl Endpoints {
    /// On the source's thread, which stays in this apartment until it ends.
    pub fn new() -> Self {
        let list = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        };
        if let Err(error) = &list {
            tracing::warn!(%error, "The deck can't reach the computer's sound");
        }
        Self {
            list: list.ok(),
            muted_here: Vec::new(),
        }
    }

    fn speakers(&self) -> Option<IAudioEndpointVolume> {
        let list = self.list.as_ref()?;
        unsafe {
            let device = list.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            device.Activate(CLSCTX_ALL, None).ok()
        }
    }

    fn microphones(&self) -> Vec<(String, IAudioEndpointVolume)> {
        self.list.as_ref().map_or(Vec::new(), |list| {
            let found = unsafe { list.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) };
            let count = found
                .as_ref()
                .map_or(0, |found| unsafe { found.GetCount().unwrap_or(0) });
            (0..count)
                .filter_map(|at| {
                    let device = unsafe { found.as_ref().ok()?.Item(at) }.ok()?;
                    let volume = unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;
                    Some((id_of(&device).ok()?, volume))
                })
                .collect()
        })
    }
}

fn id_of(device: &IMMDevice) -> Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text)
    }
}

fn is_muted(volume: &IAudioEndpointVolume) -> bool {
    unsafe { volume.GetMute() }.is_ok_and(|muted| muted.as_bool())
}

fn mute(volume: &IAudioEndpointVolume, muted: bool) -> bool {
    unsafe { volume.SetMute(muted, std::ptr::null()) }.is_ok()
}

impl Card for Endpoints {
    fn levels(&mut self) -> Levels {
        let microphones = self.microphones();
        Levels {
            sound: self.speakers().and_then(|speakers| {
                let level = unsafe { speakers.GetMasterVolumeLevelScalar() }.ok()?;
                Some(((level * 100.0).round() as u8, is_muted(&speakers)))
            }),
            fixed: false,
            mic_muted: (!microphones.is_empty())
                .then(|| microphones.iter().all(|(_, volume)| is_muted(volume))),
            mic_fixed: false,
        }
    }

    fn set_volume(&mut self, percent: u8) -> bool {
        self.speakers().is_some_and(|speakers| {
            let level = f32::from(percent) / 100.0;
            unsafe { speakers.SetMasterVolumeLevelScalar(level, std::ptr::null()) }.is_ok()
        })
    }

    fn mute(&mut self, muted: bool) -> bool {
        self.speakers()
            .is_some_and(|speakers| mute(&speakers, muted))
    }

    fn mute_mic(&mut self, muted: bool) -> bool {
        let microphones = self.microphones();
        if muted {
            let on = microphones.iter().filter(|(_, volume)| !is_muted(volume));
            let on: Vec<_> = on.collect();
            self.muted_here = on.iter().map(|(id, _)| id.clone()).collect();
            // Each of them, even when one fails.
            return on
                .iter()
                .fold(true, |all, (_, volume)| mute(volume, true) && all);
        }
        let here = |id: &String| self.muted_here.contains(id);
        // Turned off elsewhere: all of them, then.
        let any_here = microphones.iter().any(|(id, _)| here(id));
        microphones
            .iter()
            .filter(|(id, _)| !any_here || here(id))
            .fold(true, |all, (_, volume)| mute(volume, false) && all)
    }
}
