//! Event-driven loopback capture of the default console render endpoint.
//! All COM interfaces and event handles remain on the dedicated audio thread.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, GUID, HRESULT};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT,
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::moving::{From, Moving};
use super::pcm::SampleEncoding;
use super::resample::{PcmBlock, PcmFormat};
use super::{AudioResult, DeviceInUse};

const PCM_GUID: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const FLOAT_GUID: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

struct ComApartment(std::marker::PhantomData<std::rc::Rc<()>>);
impl ComApartment {
    fn new() -> windows::core::Result<Self> {
        Self::with_mode(COINIT_MULTITHREADED)
    }
    fn with_mode(mode: COINIT) -> windows::core::Result<Self> {
        // SAFETY: Drop balances every successful call on this thread.
        unsafe { CoInitializeEx(None, mode).ok()? };
        Ok(Self(std::marker::PhantomData))
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct MixFormat(*mut WAVEFORMATEX);
impl Drop for MixFormat {
    fn drop(&mut self) {
        unsafe {
            CoTaskMemFree(Some(self.0.cast()));
        }
    }
}

pub(super) fn device_id(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text?)
    }
}

fn device_name(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let properties = device.OpenPropertyStore(STGM_READ)?;
        let value = properties.GetValue(&PKEY_Device_FriendlyName)?;
        // PROPVARIANT frees its own storage; the converted PWSTR is separate.
        let name = PropVariantToStringAlloc(&value)?;
        let text = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        Ok(text?)
    }
}

/// Read-only capture endpoint level. Keep COM and the interface on the
/// microphone worker, never in the PortAudio callback.
pub(crate) struct CaptureLevel {
    volume: Endpoints::IAudioEndpointVolume,
    device: IMMDevice,
    _apartment: ComApartment,
}

impl CaptureLevel {
    pub(crate) fn find(matches: impl Fn(&str) -> bool) -> Option<Self> {
        // PortAudio may already have selected an STA on this worker. Take
        // our own reference in that apartment and balance it on drop.
        let apartment = ComApartment::with_mode(COINIT_APARTMENTTHREADED)
            .or_else(|_| ComApartment::new())
            .ok()?;
        // SAFETY: the apartment outlives the interfaces created here.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let inputs = devices
                .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
                .ok()?;
            for i in 0..inputs.GetCount().ok()? {
                let Ok(device) = inputs.Item(i) else { continue };
                if device_name(&device).is_ok_and(|name| matches(&name)) {
                    let volume = device.Activate(CLSCTX_ALL, None).ok()?;
                    return Some(Self {
                        volume,
                        device,
                        _apartment: apartment,
                    });
                }
            }
        }
        None
    }

    pub(crate) fn active(&self) -> bool {
        // SAFETY: the device is used on its original COM apartment.
        unsafe { self.device.GetState() }.is_ok_and(|state| state == DEVICE_STATE_ACTIVE)
    }

    pub(crate) fn muted(&self) -> Option<bool> {
        // SAFETY: the endpoint is owned by this worker's COM apartment.
        unsafe { self.volume.GetMute() }
            .ok()
            .map(|mute| mute.as_bool())
    }

    pub(crate) fn db(&self) -> Option<f32> {
        // SAFETY: the endpoint is owned by this worker's COM apartment.
        unsafe { self.volume.GetMasterVolumeLevel() }
            .ok()
            .filter(|db| db.is_finite())
    }
}

fn parse_format(mix: &MixFormat) -> AudioResult<(PcmFormat, SampleEncoding)> {
    if mix.0.is_null() {
        return Err("WASAPI returned no mix format".into());
    }
    let base = unsafe { mix.0.read_unaligned() };
    let (subformat, mask) = if base.wFormatTag == 0xFFFE {
        if base.cbSize < 22 {
            return Err("truncated WASAPI extensible format".into());
        }
        let extended = unsafe { mix.0.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() };
        (extended.SubFormat, extended.dwChannelMask)
    } else {
        (
            if base.wFormatTag == 3 {
                FLOAT_GUID
            } else if base.wFormatTag == 1 {
                PCM_GUID
            } else {
                return Err("unsupported WASAPI format tag".into());
            },
            0,
        )
    };
    let encoding = match (subformat, base.wBitsPerSample) {
        (guid, 32) if guid == FLOAT_GUID => SampleEncoding::Float32,
        (guid, 16) if guid == PCM_GUID => SampleEncoding::Pcm16,
        (guid, 24) if guid == PCM_GUID => SampleEncoding::Pcm24,
        (guid, 32) if guid == PCM_GUID => SampleEncoding::Pcm32,
        _ => return Err("WASAPI mix must be float32 or PCM16/24/32".into()),
    };
    let format = PcmFormat {
        rate: base.nSamplesPerSec,
        channels: base.nChannels,
        channel_mask: mask,
    };
    if !(8000..=384000).contains(&format.rate)
        || !(1..=8).contains(&format.channels)
        || usize::from(base.nBlockAlign) != usize::from(format.channels) * encoding.bytes()
    {
        return Err("invalid WASAPI mix geometry".into());
    }
    Ok((format, encoding))
}

/// Another app took the output in exclusive mode: shared-mode loopback
/// can't open until it lets go, which the audio stage waits out.
fn in_use(
    error: Box<dyn std::error::Error + Send + Sync>,
) -> Box<dyn std::error::Error + Send + Sync> {
    if error
        .downcast_ref::<windows::core::Error>()
        .is_some_and(|error| error.code() == AUDCLNT_E_DEVICE_IN_USE)
    {
        Box::new(DeviceInUse)
    } else {
        error
    }
}

/// A recording of what this PC plays.
struct Loopback {
    capture: IAudioCaptureClient,
    client: IAudioClient,
    event: Event,
    format: PcmFormat,
    encoding: SampleEncoding,
    first: bool,
    idle: bool,
    last_packet: Instant,
}

impl Loopback {
    /// What `device` plays.
    fn of_output(device: &IMMDevice) -> AudioResult<Self> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = MixFormat(client.GetMixFormat()?);
            let (format, encoding) = parse_format(&mix)?;
            Self::start(client, mix.0, format, encoding)
        }
    }

    /// What every program plays, on any output and before its volume. Windows
    /// mixes it in the format asked for.
    fn of_programs() -> AudioResult<Self> {
        let format = PcmFormat::STEREO_48K;
        let encoding = SampleEncoding::Float32;
        let frame = format.channels * encoding.bytes() as u16;
        let wanted = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: format.channels,
            nSamplesPerSec: format.rate,
            nAvgBytesPerSec: format.rate * u32::from(frame),
            nBlockAlign: frame,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        unsafe { Self::start(programs()?, &wanted, format, encoding) }
    }

    unsafe fn start(
        client: IAudioClient,
        wave: *const WAVEFORMATEX,
        format: PcmFormat,
        encoding: SampleEncoding,
    ) -> AudioResult<Self> {
        // Shared mode needs a zero periodicity. The requested buffer is
        // 10 ms (100 ns units); WASAPI chooses its supported engine period.
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            100_000,
            0,
            wave,
            None,
        )?;
        let event = Event(CreateEventW(None, false, false, None)?);
        client.SetEventHandle(event.0)?;
        let capture = client.GetService()?;
        client.Start()?;
        Ok(Self {
            capture,
            client,
            event,
            format,
            encoding,
            first: true,
            idle: false,
            last_packet: Instant::now(),
        })
    }

    fn read(&mut self) -> AudioResult<Option<PcmBlock>> {
        unsafe {
            if self.capture.GetNextPacketSize()? == 0 {
                // Bound the wait so stop, device switches, and a disconnected
                // client are observed without waiting for audio to be played.
                if WaitForSingleObject(self.event.0, 10) == WAIT_FAILED {
                    return Err(windows::core::Error::from_win32().into());
                }
                if self.capture.GetNextPacketSize()? == 0 {
                    let elapsed = self.last_packet.elapsed();
                    if elapsed < Duration::from_millis(20) {
                        return Ok(None);
                    }
                    // An idle render engine may publish no buffers at all.
                    // Keep the capture clock moving with digital silence.
                    let (frames, span) = super::pcm::silence_span(self.format.rate, elapsed);
                    let stalled = elapsed > Duration::from_millis(100);
                    self.last_packet = if stalled {
                        Instant::now()
                    } else {
                        self.last_packet + span
                    };
                    self.idle = true;
                    return Ok(Some(PcmBlock {
                        format: self.format,
                        samples: vec![0.0; frames * usize::from(self.format.channels)],
                        capture_ts_us: crate::clock::host_now_us()
                            .saturating_sub(span.as_micros() as u64),
                        discontinuity: std::mem::take(&mut self.first) || stalled,
                    }));
                }
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0;
            let mut flags = 0;
            let mut qpc_100ns = 0;
            self.capture.GetBuffer(
                &mut data,
                &mut frames,
                &mut flags,
                None,
                Some(&mut qpc_100ns),
            )?;
            if frames == 0 {
                return Ok(None);
            }
            // Always release the WASAPI buffer, including malformed format,
            // non-finite PCM, and oversize backlog error paths.
            let result = (|| -> AudioResult<PcmBlock> {
                if frames > self.format.rate / 10 {
                    return Err("WASAPI capture backlog exceeds 100 ms".into());
                }
                let samples = frames as usize * usize::from(self.format.channels);
                let pcm = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    vec![0.0; samples]
                } else {
                    if data.is_null() {
                        return Err("WASAPI returned a null PCM buffer".into());
                    }
                    self.encoding.convert(std::slice::from_raw_parts(
                        data,
                        samples * self.encoding.bytes(),
                    ))?
                };
                let mut timestamp = crate::clock::host_now_us()
                    .saturating_sub(u64::from(frames) * 1_000_000 / u64::from(self.format.rate));
                if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 {
                    let mut counter = 0;
                    let mut frequency = 0;
                    if QueryPerformanceCounter(&mut counter).is_ok()
                        && QueryPerformanceFrequency(&mut frequency).is_ok()
                        && frequency > 0
                        && counter >= 0
                    {
                        let now_100ns = (counter as u128 * 10_000_000 / frequency as u128) as u64;
                        let age_us = now_100ns.saturating_sub(qpc_100ns) / 10;
                        timestamp = crate::clock::host_now_us().saturating_sub(age_us);
                    }
                }
                Ok(PcmBlock {
                    format: self.format,
                    samples: pcm,
                    capture_ts_us: timestamp,
                    discontinuity: std::mem::take(&mut self.first)
                        || std::mem::take(&mut self.idle)
                        || flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0,
                })
            })();
            self.capture.ReleaseBuffer(frames)?;
            self.last_packet = Instant::now();
            result.map(Some)
        }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Windows tells it, on a thread of its own, that the client is there.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Option<&IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// A PROPVARIANT that points to a block of bytes, as Windows lays it out.
#[repr(C)]
struct Blob {
    kind: u16,
    reserved: [u16; 3],
    size: u32,
    data: *const std::ffi::c_void,
}
const VT_BLOB: u16 = 65;

/// Records every program but this one. Windows before 2020 has none.
fn programs() -> AudioResult<IAudioClient> {
    let wanted = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: std::process::id(),
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let blob = Blob {
        kind: VT_BLOB,
        reserved: [0; 3],
        size: size_of_val(&wanted) as u32,
        data: (&raw const wanted).cast(),
    };
    let (tell, told) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(tell).into();
    // SAFETY: `blob` and what it points to outlive the call, which copies
    // them, and nothing frees either. The result is read once it is there.
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some((&raw const blob).cast()),
            &handler,
        )?;
        told.recv_timeout(Duration::from_secs(2))
            .map_err(|_| "Windows didn't answer about the programs' sound")?;
        let mut result = HRESULT(0);
        let mut client = None;
        operation.GetActivateResult(&mut result, &mut client)?;
        result.ok()?;
        Ok(client.ok_or("Windows gave no audio client")?.cast()?)
    }
}

/// Whether a program can be heard on `device`, or could be if that weren't
/// muted. False when Windows doesn't say.
fn plays(device: &IMMDevice) -> bool {
    // SAFETY: asks each session of this output for numbers.
    let ask = || -> windows::core::Result<bool> {
        unsafe {
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for at in 0..sessions.GetCount()? {
                let session = sessions.GetSession(at)?;
                if session.GetState()? != AudioSessionStateActive
                    || session.cast::<IAudioSessionControl2>()?.GetProcessId()?
                        == std::process::id()
                {
                    continue;
                }
                let volume: ISimpleAudioVolume = session.cast()?;
                let loud = session.cast::<IAudioMeterInformation>()?.GetPeakValue()?
                    * volume.GetMasterVolume()?;
                if loud > AUDIBLE && !volume.GetMute()?.as_bool() {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    };
    // If Windows can't say, better twice than not at all.
    ask().unwrap_or(true)
}

/// -60 dB: what a recording can't have lost to rounding.
const AUDIBLE: f32 = 0.001;

/// How the sound of each output arrived while this PC was silent, by id.
static ARRIVES: parking_lot::Mutex<BTreeMap<String, Option<From>>> =
    parking_lot::Mutex::new(BTreeMap::new());

fn known(id: &str) -> Option<From> {
    let known = ARRIVES.lock().get(id).copied();
    known.unwrap_or(Some(From::Output))
}

fn silence() -> Box<dyn Any> {
    Box::new(super::quiet::Quiet::start().map_err(|error| {
        tracing::warn!(%error, "This PC can't be silenced; it plays too");
    }))
}

/// The default output, and the recording of its sound.
struct Stream {
    heard: Loopback,
    from: From,
    device: IMMDevice,
    id: String,
    name: String,
}

impl Stream {
    fn open(enumerator: &IMMDeviceEnumerator) -> AudioResult<Self> {
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole)? };
        let id = device_id(&device)?;
        let name = match device_name(&device) {
            Ok(name) => {
                crate::telemetry::note_audio_device(&name);
                name
            }
            Err(_) => "Default PC output".into(),
        };
        let heard = Loopback::of_output(&device)?;
        let format = heard.format;
        tracing::info!(device = %name, rate = format.rate, channels = format.channels, "WASAPI loopback active");
        Ok(Self {
            heard,
            from: From::Output,
            device,
            id,
            name,
        })
    }

    /// The next sound, with the PC silent if it `moves` to the device.
    fn read(&mut self, moving: &mut Moving, moves: bool) -> AudioResult<Option<PcmBlock>> {
        let from = moving.from(moves, silence);
        if from != self.from {
            self.record(from, moving)?;
        }
        let block = self.heard.read()?;
        if let Some(block) = &block {
            let quiet = |sample: &f32| sample.abs() < AUDIBLE / 100.0;
            let silence = block.samples.iter().all(quiet);
            moving.heard(silence, Instant::now(), || plays(&self.device));
        }
        self.remember(moving);
        Ok(block)
    }

    fn remember(&self, moving: &Moving) {
        let arrives = moving.arrives();
        if known(&self.id) == arrives {
            return;
        }
        ARRIVES.lock().insert(self.id.clone(), arrives);
        match arrives {
            Some(from) => {
                tracing::info!(output = %self.name, ?from, "This PC's sound arrives another way while it is silent");
            }
            None => {
                tracing::warn!(output = %self.name, "This PC plays too: its sound doesn't arrive while it is silent");
            }
        }
    }

    fn record(&mut self, from: From, moving: &mut Moving) -> AudioResult<()> {
        self.heard = match from {
            From::Output => Loopback::of_output(&self.device)?,
            From::Programs => match Loopback::of_programs() {
                Ok(programs) => programs,
                Err(error) => {
                    tracing::warn!(%error, "The programs' sound can't be recorded");
                    moving.no_programs();
                    return Ok(());
                }
            },
        };
        self.from = from;
        Ok(())
    }
}

pub struct WasapiSource {
    // Declaration order ensures interfaces are released before CoUninitialize.
    stream: Option<Stream>,
    moving: Moving,
    moves: Box<dyn Fn() -> bool>,
    enumerator: IMMDeviceEnumerator,
    _apartment: ComApartment,
    check_at: Instant,
    retry_at: Instant,
    unavailable_since: Option<Instant>,
}

impl WasapiSource {
    /// `moves`: this PC is to be silent while its sound is on the device.
    pub fn new(moves: Box<dyn Fn() -> bool>) -> AudioResult<Self> {
        let apartment = ComApartment::new()?;
        let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let stream = Stream::open(&enumerator).map_err(in_use)?;
        Ok(Self {
            moving: Moving::new(known(&stream.id)),
            moves,
            stream: Some(stream),
            enumerator,
            _apartment: apartment,
            check_at: Instant::now(),
            retry_at: Instant::now(),
            unavailable_since: None,
        })
    }

    pub fn name(&self) -> &str {
        self.stream
            .as_ref()
            .map_or("Reconnecting PC audio", |stream| stream.name.as_str())
    }

    pub fn read(&mut self) -> AudioResult<Option<PcmBlock>> {
        if self.stream.is_none() {
            if Instant::now() < self.retry_at {
                std::thread::sleep(Duration::from_millis(10));
                return Ok(None);
            }
            match Stream::open(&self.enumerator) {
                Ok(stream) => {
                    self.moving.follow(known(&stream.id));
                    self.stream = Some(stream);
                }
                Err(error) => {
                    // An app holding the output to itself is waited out by
                    // the audio stage, which shows why.
                    let error = in_use(error);
                    if super::is_device_in_use(error.as_ref())
                        || self
                            .unavailable_since
                            .get_or_insert_with(Instant::now)
                            .elapsed()
                            >= Duration::from_secs(5)
                    {
                        return Err(error);
                    }
                    self.retry_at = Instant::now() + Duration::from_millis(250);
                    return Ok(None);
                }
            }
        }
        if Instant::now() >= self.check_at {
            self.check_at = Instant::now() + Duration::from_millis(500);
            let current = unsafe { self.enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                .and_then(|device| device_id(&device));
            if current
                .as_ref()
                .is_ok_and(|id| self.stream.as_ref().is_some_and(|stream| &stream.id != id))
                || current.is_err()
            {
                self.reopen();
                return Ok(None);
            }
        }
        let moves = (self.moves)();
        let stream = self.stream.as_mut().unwrap();
        match stream.read(&mut self.moving, moves) {
            Ok(block) => {
                if block.is_some() {
                    self.unavailable_since = None;
                }
                Ok(block)
            }
            Err(error) => {
                if error
                    .downcast_ref::<windows::core::Error>()
                    .is_some_and(|error| {
                        [
                            AUDCLNT_E_DEVICE_INVALIDATED,
                            AUDCLNT_E_RESOURCES_INVALIDATED,
                            AUDCLNT_E_SERVICE_NOT_RUNNING,
                        ]
                        .contains(&error.code())
                    })
                {
                    self.reopen();
                    Ok(None)
                } else {
                    Err(in_use(error))
                }
            }
        }
    }

    fn reopen(&mut self) {
        self.stream = None;
        self.unavailable_since.get_or_insert_with(Instant::now);
        self.retry_at = Instant::now();
        tracing::info!("Default PC audio endpoint changed; reopening loopback");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_output_in_use_waits_for_the_other_app() {
        let busy = in_use(windows::core::Error::from(AUDCLNT_E_DEVICE_IN_USE).into());
        assert!(super::super::is_device_in_use(busy.as_ref()));
        // Reopened in place, or not something waiting fixes: unchanged.
        for code in [
            AUDCLNT_E_DEVICE_INVALIDATED,
            AUDCLNT_E_RESOURCES_INVALIDATED,
            AUDCLNT_E_SERVICE_NOT_RUNNING,
            AUDCLNT_E_ENDPOINT_CREATE_FAILED,
            AUDCLNT_E_UNSUPPORTED_FORMAT,
            AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED,
        ] {
            let other = in_use(windows::core::Error::from(code).into());
            assert!(!super::super::is_device_in_use(other.as_ref()), "{code:?}");
            assert_eq!(
                other
                    .downcast_ref::<windows::core::Error>()
                    .map(|error| error.code()),
                Some(code)
            );
        }
        let text = in_use("invalid WASAPI mix geometry".into());
        assert_eq!(text.to_string(), "invalid WASAPI mix geometry");
    }
}
