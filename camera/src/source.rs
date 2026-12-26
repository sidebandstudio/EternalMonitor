//! The camera: one stream, started and stopped by the camera service.

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, PoisonError};

use windows::core::{
    implement, w, ComObject, IUnknown, Interface, Result, GUID, HRESULT, PROPVARIANT,
};
use windows::Win32::Foundation::{ERROR_SET_NOT_FOUND, E_INVALIDARG, E_POINTER, S_OK};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSCAMERAPROFILE_Legacy, KSIDENTIFIER,
};
use windows::Win32::Media::MediaFoundation::*;

use crate::activate::attributes;
use crate::stream::{Stream, STREAM};

#[implement(IMFMediaSourceEx, IMFGetService, IKsControl, IMFSampleAllocatorControl)]
pub struct Source {
    attributes: IMFAttributes,
    /// `None` once the service shut the camera down.
    live: Mutex<Option<Live>>,
}

struct Live {
    events: IMFMediaEventQueue,
    presentation: IMFPresentationDescriptor,
    stream: ComObject<Stream>,
}

impl Source {
    /// The camera for the user the service's attributes name.
    pub fn create(given: &IMFAttributes) -> Result<IMFMediaSourceEx> {
        let store = attributes()?;
        let stream = ComObject::new(Stream::new(given)?);
        // SAFETY: Media Foundation objects made here, and live places for the
        // answers.
        let source = unsafe {
            given.CopyAllItems(&store)?;
            let profile = MFCreateSensorProfile(&KSCAMERAPROFILE_Legacy, 0, None)?;
            profile.AddProfileFilter(STREAM, w!("((RES==;FRT<=30,1;SUT==))"))?;
            let profiles = MFCreateSensorProfileCollection()?;
            profiles.AddProfile(&profile)?;
            store.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &profiles)?;
            let presentation = MFCreatePresentationDescriptor(Some(&[Some(stream.descriptor())]))?;
            // Not every program chooses the stream itself.
            presentation.SelectStream(0)?;
            ComObject::new(Source {
                attributes: store,
                live: Mutex::new(Some(Live {
                    events: MFCreateEventQueue()?,
                    presentation,
                    stream: stream.clone(),
                })),
            })
        };
        let source: IMFMediaSourceEx = source.to_interface();
        stream.belongs_to(source.cast()?);
        Ok(source)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Live>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn events(&self) -> Result<IMFMediaEventQueue> {
        let live = self.lock();
        let live = live.as_ref().ok_or(MF_E_SHUTDOWN)?;
        Ok(live.events.clone())
    }
}

/// Queues an event about `object`.
pub fn tell(events: &IMFMediaEventQueue, what: MF_EVENT_TYPE, object: &IUnknown) -> Result<()> {
    // SAFETY: live objects.
    unsafe { events.QueueEventParamUnk(what.0 as u32, &GUID::zeroed(), S_OK, object) }
}

/// Queues an event about this moment.
fn tell_time(events: &IMFMediaEventQueue, what: MF_EVENT_TYPE) -> Result<()> {
    // SAFETY: a live queue, and the value outlives the call.
    unsafe {
        let now = PROPVARIANT::from(MFGetSystemTime());
        events.QueueEventParamVar(what.0 as u32, &GUID::zeroed(), S_OK, &now)
    }
}

/// The event methods are the queue's, for the camera and for its stream.
macro_rules! event_methods {
    ($object:ty) => {
        impl IMFMediaEventGenerator_Impl for $object {
            fn GetEvent(
                &self,
                flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
            ) -> Result<IMFMediaEvent> {
                // Waits for the next event, so without a lock.
                let events = self.events()?;
                // SAFETY: a live queue.
                unsafe { events.GetEvent(flags.0) }
            }

            fn BeginGetEvent(
                &self,
                callback: Option<&IMFAsyncCallback>,
                state: Option<&IUnknown>,
            ) -> Result<()> {
                // SAFETY: the caller's objects.
                unsafe { self.events()?.BeginGetEvent(callback, state) }
            }

            fn EndGetEvent(&self, result: Option<&IMFAsyncResult>) -> Result<IMFMediaEvent> {
                // SAFETY: the caller's object.
                unsafe { self.events()?.EndGetEvent(result) }
            }

            fn QueueEvent(
                &self,
                what: u32,
                extended: *const GUID,
                status: HRESULT,
                value: *const PROPVARIANT,
            ) -> Result<()> {
                // SAFETY: the caller's arguments, unchanged.
                unsafe {
                    self.events()?
                        .QueueEventParamVar(what, extended, status, value)
                }
            }
        }
    };
}
pub(crate) use event_methods;

/// Neither the camera nor its stream has settings such as zoom or brightness.
macro_rules! no_settings {
    ($object:ty) => {
        impl IKsControl_Impl for $object {
            fn KsProperty(
                &self,
                _: *const KSIDENTIFIER,
                _: u32,
                _: *mut c_void,
                _: u32,
                _: *mut u32,
            ) -> Result<()> {
                Err(ERROR_SET_NOT_FOUND.into())
            }

            fn KsMethod(
                &self,
                _: *const KSIDENTIFIER,
                _: u32,
                _: *mut c_void,
                _: u32,
                _: *mut u32,
            ) -> Result<()> {
                Err(ERROR_SET_NOT_FOUND.into())
            }

            fn KsEvent(
                &self,
                _: *const KSIDENTIFIER,
                _: u32,
                _: *mut c_void,
                _: u32,
                _: *mut u32,
            ) -> Result<()> {
                Err(ERROR_SET_NOT_FOUND.into())
            }
        }
    };
}
pub(crate) use no_settings;

event_methods!(Source_Impl);
no_settings!(Source_Impl);

impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        let live = self.lock();
        let live = live.as_ref().ok_or(MF_E_SHUTDOWN)?;
        // SAFETY: a live object.
        unsafe { live.presentation.Clone() }
    }

    fn Start(
        &self,
        presentation: Option<&IMFPresentationDescriptor>,
        time_format: *const GUID,
        _: *const PROPVARIANT,
    ) -> Result<()> {
        let presentation = presentation.ok_or(E_POINTER)?;
        // SAFETY: the caller's objects, and live places for the answers.
        unsafe {
            if !time_format.is_null() && *time_format != GUID::zeroed() {
                return Err(E_INVALIDARG.into());
            }
            if presentation.GetStreamDescriptorCount()? != 1 {
                return Err(E_INVALIDARG.into());
            }
            let mut selected = false.into();
            let mut descriptor = None;
            presentation.GetStreamDescriptorByIndex(0, &mut selected, &mut descriptor)?;
            let descriptor = descriptor.ok_or(E_POINTER)?;

            let live = self.lock();
            let live = live.as_ref().ok_or(MF_E_SHUTDOWN)?;
            if selected.as_bool() {
                let wanted = descriptor.GetMediaTypeHandler()?.GetCurrentMediaType()?;
                // A program that changes the size while the camera runs waits
                // for "updated"; without it, it would wait for ever.
                let what = if live.stream.is_stopped() {
                    MENewStream
                } else {
                    MEUpdatedStream
                };
                live.presentation.SelectStream(0)?;
                let stream: IMFMediaStream2 = live.stream.to_interface();
                tell(&live.events, what, &stream.cast()?)?;
                live.stream.start(&wanted)?;
            } else {
                live.presentation.DeselectStream(0)?;
                live.stream.stop()?;
            }
            tell_time(&live.events, MESourceStarted)
        }
    }

    fn Stop(&self) -> Result<()> {
        let live = self.lock();
        let live = live.as_ref().ok_or(MF_E_SHUTDOWN)?;
        live.stream.stop()?;
        // SAFETY: a live object.
        unsafe { live.presentation.DeselectStream(0)? };
        tell_time(&live.events, MESourceStopped)
    }

    fn Pause(&self) -> Result<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        let live = self.lock().take().ok_or(MF_E_SHUTDOWN)?;
        live.stream.shut_down();
        // SAFETY: a live queue.
        unsafe { live.events.Shutdown() }
    }
}

impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        Ok(self.attributes.clone())
    }

    fn GetStreamAttributes(&self, stream: u32) -> Result<IMFAttributes> {
        let live = self.lock();
        let live = live.as_ref().ok_or(MF_E_SHUTDOWN)?;
        if stream != STREAM {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        Ok(live.stream.attributes())
    }

    /// Pictures are copied by the processor, so a graphics card is no use.
    fn SetD3DManager(&self, _: Option<&IUnknown>) -> Result<()> {
        Ok(())
    }
}

impl IMFGetService_Impl for Source_Impl {
    fn GetService(&self, _: *const GUID, _: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if !object.is_null() {
            // SAFETY: the caller's place for the answer.
            unsafe { *object = std::ptr::null_mut() };
        }
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IMFSampleAllocatorControl_Impl for Source_Impl {
    fn SetDefaultAllocator(&self, stream: u32, allocator: Option<&IUnknown>) -> Result<()> {
        let live = self.lock();
        let live = live.as_ref().ok_or(MF_E_SHUTDOWN)?;
        if stream != STREAM {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        live.stream
            .use_allocator(allocator.ok_or(E_POINTER)?.cast()?);
        Ok(())
    }

    fn GetAllocatorUsage(
        &self,
        stream: u32,
        input: *mut u32,
        usage: *mut MFSampleAllocatorUsage,
    ) -> Result<()> {
        if input.is_null() || usage.is_null() {
            return Err(E_POINTER.into());
        }
        if stream != STREAM {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        // SAFETY: checked above.
        unsafe {
            *input = stream;
            *usage = MFSampleAllocatorUsage_UsesProvidedAllocator;
        }
        Ok(())
    }
}
