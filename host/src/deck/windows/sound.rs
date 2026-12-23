//! The volume of Windows' speakers and its microphones.

use std::cell::RefCell;

use windows::core::Result;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::deck::speakers::{Device, Hal, Side};

/// What plays and records here. Windows calls each by a long name; its
/// number is its place in this list, for as long as the list is there.
pub(super) struct Endpoints {
    list: Option<IMMDeviceEnumerator>,
    known: RefCell<Vec<(String, IAudioEndpointVolume)>>,
}

impl Endpoints {
    /// On the thread that uses it, which stays in this apartment until it
    /// ends.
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
            known: RefCell::default(),
        }
    }

    /// The number of `device`. One that was away has the same again.
    fn number(&self, device: &IMMDevice) -> Result<Device> {
        let volume = unsafe { device.Activate(CLSCTX_ALL, None) }?;
        let name = name_of(device)?;
        let mut known = self.known.borrow_mut();
        let place = known.iter().position(|(one, _)| *one == name);
        if let Some(place) = place {
            known[place].1 = volume;
            return Ok(place as Device);
        }
        known.push((name, volume));
        Ok(known.len() as Device - 1)
    }

    fn with<T>(
        &self,
        device: Device,
        ask: impl FnOnce(&IAudioEndpointVolume) -> Result<T>,
    ) -> Option<T> {
        let known = self.known.borrow();
        let (_, volume) = known.get(device as usize)?;
        let answer = ask(volume);
        if let Err(error) = &answer {
            tracing::debug!(%error, "A device didn't answer about its sound");
        }
        answer.ok()
    }
}

fn name_of(device: &IMMDevice) -> Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text)
    }
}

impl Hal for Endpoints {
    fn name(&self, device: Device) -> String {
        let known = self.known.borrow();
        known[device as usize].0.clone()
    }

    fn used(&self, side: Side) -> Option<Device> {
        let flow = match side {
            Side::Output => eRender,
            Side::Input => eCapture,
        };
        let device = unsafe { self.list.as_ref()?.GetDefaultAudioEndpoint(flow, eConsole) };
        self.number(&device.ok()?).ok()
    }

    fn microphones(&self) -> Vec<Device> {
        let all = || -> Result<Vec<Device>> {
            let Some(list) = &self.list else {
                return Ok(Vec::new());
            };
            unsafe {
                let found = list.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
                let places = 0..found.GetCount()?;
                let numbers = places.filter_map(|at| self.number(&found.Item(at).ok()?).ok());
                Ok(numbers.collect())
            }
        };
        all().unwrap_or_default()
    }

    /// Asked only about one that can't be turned off, and Windows gives each
    /// a switch: it said nothing, so it counts as heard.
    fn runs(&self, _: Device) -> bool {
        true
    }

    /// A microphone has its switch, and keeps how loud it is.
    fn volume(&self, device: Device, side: Side) -> Option<f32> {
        let level = |volume: &IAudioEndpointVolume| unsafe { volume.GetMasterVolumeLevelScalar() };
        (side == Side::Output)
            .then(|| self.with(device, level))
            .flatten()
    }

    fn set_volume(&mut self, device: Device, _: Side, volume: f32) -> bool {
        self.with(device, |it| unsafe {
            it.SetMasterVolumeLevelScalar(volume, std::ptr::null())
        })
        .is_some()
    }

    fn muted(&self, device: Device, _: Side) -> Option<bool> {
        self.with(device, |it| unsafe { it.GetMute() })
            .map(|muted| muted.as_bool())
    }

    fn set_muted(&mut self, device: Device, _: Side, muted: bool) -> bool {
        self.with(device, |it| unsafe { it.SetMute(muted, std::ptr::null()) })
            .is_some()
    }

    fn silent_at_zero(&self, _: Device) -> bool {
        false
    }
}
