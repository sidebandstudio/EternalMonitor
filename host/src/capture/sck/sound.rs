//! An `SCStream` of everything this Mac plays. ScreenCaptureKit has no stream
//! without a picture, so this one also gets the smallest one there is, once
//! a second, and leaves it.

use std::ffi::c_void;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_graphics::{CGMainDisplayID, CGPreflightScreenCaptureAccess};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamOutput,
    SCStreamOutputType,
};

use super::stream::{begin, failure_from, shareable_displays};
use super::{mailbox, CaptureFailure, Delivery, Inbox, Mailbox};
use crate::audio::resample::{PcmBlock, PcmFormat};
use crate::audio::SAMPLE_RATE;

/// Blocks waiting for the audio thread: 160 ms, more than the sender takes.
const QUEUE: usize = 8;

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioBuffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

/// An `AudioBufferList` with room for a buffer per channel.
#[repr(C)]
struct AudioBuffers {
    count: u32,
    buffers: [AudioBuffer; 2],
}

/// `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Clone, Copy)]
struct AudioFormat {
    rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLOAT: u32 = 1;
const BIG_ENDIAN: u32 = 1 << 1;

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetFormatDescription(sample: *mut c_void) -> *const c_void;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(
        description: *const c_void,
    ) -> *const AudioFormat;
    fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample: *mut c_void,
        size_needed: *mut usize,
        list: *mut AudioBuffers,
        list_size: usize,
        structure_allocator: *const c_void,
        block_allocator: *const c_void,
        flags: u32,
        block: *mut *const c_void,
    ) -> i32;
    fn CMSampleBufferGetPresentationTimeStamp(sample: *mut c_void) -> CMTime;
    fn CMClockGetHostTimeClock() -> *const c_void;
    fn CMClockGetTime(clock: *const c_void) -> CMTime;
    fn CMTimeGetSeconds(time: CMTime) -> f64;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: *const c_void);
}

/// The sound in `sample`: 32-bit floats at 48 kHz, as was asked for, in one
/// buffer per channel or in one for both. `None` for anything else.
///
/// # Safety
/// `sample` must be a valid `CMSampleBuffer`.
unsafe fn read_sound(sample: *mut c_void) -> Option<PcmBlock> {
    let format = CMAudioFormatDescriptionGetStreamBasicDescription(
        CMSampleBufferGetFormatDescription(sample),
    )
    .as_ref()?;
    if format.id != LINEAR_PCM
        || format.flags & (FLOAT | BIG_ENDIAN) != FLOAT
        || format.bits != 32
        || format.rate != f64::from(SAMPLE_RATE)
    {
        return None;
    }
    let mut list = AudioBuffers {
        count: 0,
        buffers: [AudioBuffer {
            channels: 0,
            bytes: 0,
            data: std::ptr::null_mut(),
        }; 2],
    };
    // CoreMedia takes exactly the size it names here, not a larger one.
    let null = std::ptr::null();
    let mut size = 0;
    CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample,
        &mut size,
        std::ptr::null_mut(),
        0,
        null,
        null,
        0,
        std::ptr::null_mut(),
    );
    if size == 0 || size > size_of::<AudioBuffers>() {
        return None;
    }
    let mut block = null;
    let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample,
        std::ptr::null_mut(),
        &mut list,
        size,
        null,
        null,
        0,
        &mut block,
    );
    if status != 0 {
        return None;
    }
    // Clean and in range, as WASAPI's are.
    let floats = |buffer: &AudioBuffer| -> Vec<f32> {
        if buffer.data.is_null() {
            return Vec::new();
        }
        std::slice::from_raw_parts(buffer.data.cast::<f32>(), buffer.bytes as usize / 4)
            .iter()
            .map(|sample| {
                if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            })
            .collect()
    };
    let samples = match (&list.buffers, list.count) {
        ([left, right], 2) if left.channels == 1 && right.channels == 1 => floats(left)
            .into_iter()
            .zip(floats(right))
            .flat_map(|(left, right)| [left, right])
            .collect(),
        ([both, _], 1) if both.channels == 2 => floats(both),
        ([one, _], 1) if one.channels == 1 => {
            floats(one).into_iter().flat_map(|s| [s, s]).collect()
        }
        _ => Vec::new(),
    };
    CFRelease(block);
    if samples.is_empty() {
        return None;
    }
    let length_us = samples.len() as u64 / 2 * 1_000_000 / u64::from(SAMPLE_RATE);
    let age = CMTimeGetSeconds(CMClockGetTime(CMClockGetHostTimeClock()))
        - CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample));
    let age_us = if (0.0..1.0).contains(&age) {
        (age * 1e6) as u64
    } else {
        length_us
    };
    Some(PcmBlock {
        format: PcmFormat::STEREO_48K,
        samples,
        capture_ts_us: crate::clock::host_now_us().saturating_sub(age_us),
        discontinuity: false,
    })
}

struct Ivars {
    sound: Mailbox<PcmBlock>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class
    // implements no Drop.
    #[unsafe(super(NSObject))]
    #[name = "EternalMonitorSoundOutput"]
    #[ivars = Ivars]
    struct SoundOutput;

    unsafe impl NSObjectProtocol for SoundOutput {}

    unsafe impl SCStreamOutput for SoundOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Audio {
                return;
            }
            // SAFETY: ScreenCaptureKit lends a valid sample buffer for the
            // call; its sound is copied before it returns.
            if let Some(block) =
                unsafe { read_sound(sample as *const CMSampleBuffer as *mut c_void) }
            {
                self.ivars().sound.frame(block);
            }
        }
    }

    unsafe impl SCStreamDelegate for SoundOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            self.ivars().sound.stop(failure_from(Some(error)));
        }
    }
);

/// A running capture of this Mac's sound. Stops when dropped.
pub struct SoundStream {
    stream: Retained<SCStream>,
    _output: Retained<SoundOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    sound: Inbox<PcmBlock>,
}

impl SoundStream {
    /// Never asks for the grant: without it this fails.
    pub fn start() -> Result<Self, CaptureFailure> {
        if !CGPreflightScreenCaptureAccess() {
            return Err(CaptureFailure::PermissionDenied);
        }
        let displays = shareable_displays()?;
        // The sound is that of the whole Mac, whichever display it is.
        let main = CGMainDisplayID();
        let (_, display) = displays
            .iter()
            .find(|(id, _)| *id == main)
            .or(displays.first())
            .ok_or(CaptureFailure::DisplayNotFound(main))?;
        let (mailbox, sound) = mailbox(QUEUE);
        // SAFETY: NSObject's designated initialiser.
        let output: Retained<SoundOutput> = unsafe {
            let this = SoundOutput::alloc().set_ivars(Ivars { sound: mailbox });
            msg_send![super(this), init]
        };
        let queue = DispatchQueue::new("com.sidebandstudio.eternalmonitor.sound", None);
        // SAFETY: plain ScreenCaptureKit object setup with valid arguments;
        // the output and queue outlive the stream (both are held in `Self`).
        let stream = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display.0,
                &NSArray::new(),
            );
            let config = SCStreamConfiguration::new();
            config.setWidth(2);
            config.setHeight(2);
            config.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: 1,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            config.setShowsCursor(false);
            config.setCapturesAudio(true);
            config.setSampleRate(SAMPLE_RATE as isize);
            config.setChannelCount(2);
            config.setExcludesCurrentProcessAudio(true);
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            );
            for kind in [SCStreamOutputType::Screen, SCStreamOutputType::Audio] {
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        ProtocolObject::from_ref(&*output),
                        kind,
                        Some(&queue),
                    )
                    .map_err(|error| failure_from(Some(&error)))?;
            }
            stream
        };
        begin(&stream, &mut || {})?;
        tracing::info!("ScreenCaptureKit sound capture started");
        Ok(Self {
            stream,
            _output: output,
            _queue: queue,
            sound,
        })
    }

    pub fn next(&self, wait: Duration) -> Option<Delivery<PcmBlock>> {
        self.sound.next(wait)
    }
}

impl Drop for SoundStream {
    fn drop(&mut self) {
        // SAFETY: a started stream; no completion handler is needed.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct Timing {
        duration: CMTime,
        presentation: CMTime,
        decode: CMTime,
    }

    extern "C" {
        fn CMAudioFormatDescriptionCreate(
            allocator: *const c_void,
            format: *const AudioFormat,
            layout_size: usize,
            layout: *const c_void,
            cookie_size: usize,
            cookie: *const c_void,
            extensions: *const c_void,
            out: *mut *const c_void,
        ) -> i32;
        fn CMSampleBufferCreate(
            allocator: *const c_void,
            data: *const c_void,
            ready: u8,
            make_ready: *const c_void,
            make_ready_refcon: *const c_void,
            description: *const c_void,
            samples: isize,
            timings: isize,
            timing: *const Timing,
            sizes: isize,
            size: *const usize,
            out: *mut *mut c_void,
        ) -> i32;
        fn CMSampleBufferSetDataBufferFromAudioBufferList(
            sample: *mut c_void,
            structure_allocator: *const c_void,
            block_allocator: *const c_void,
            flags: u32,
            list: *const AudioBuffers,
        ) -> i32;
    }

    const NON_INTERLEAVED: u32 = 1 << 5;
    const PACKED: u32 = 1 << 3;

    /// Made-up sound that ended just now, as ScreenCaptureKit hands it over.
    fn heard(rate: u32, buffers: &mut [Vec<f32>]) -> Option<PcmBlock> {
        let null = std::ptr::null();
        let planar = buffers.len() == 2;
        let channels_each = if planar { 1 } else { 2 };
        let frames = buffers[0].len() / channels_each;
        let format = AudioFormat {
            rate: f64::from(rate),
            id: LINEAR_PCM,
            flags: FLOAT | PACKED | if planar { NON_INTERLEAVED } else { 0 },
            bytes_per_packet: 4 * channels_each as u32,
            frames_per_packet: 1,
            bytes_per_frame: 4 * channels_each as u32,
            channels: 2,
            bits: 32,
            reserved: 0,
        };
        let mut list = AudioBuffers {
            count: buffers.len() as u32,
            buffers: [AudioBuffer {
                channels: channels_each as u32,
                bytes: 0,
                data: std::ptr::null_mut(),
            }; 2],
        };
        for (buffer, samples) in list.buffers.iter_mut().zip(buffers) {
            buffer.bytes = samples.len() as u32 * 4;
            buffer.data = samples.as_mut_ptr().cast();
        }
        let time = |value, timescale| CMTime {
            value,
            timescale,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        // SAFETY: valid pointers; both objects are released below.
        unsafe {
            let now = CMTimeGetSeconds(CMClockGetTime(CMClockGetHostTimeClock()));
            let began = now - frames as f64 / f64::from(rate);
            let timing = Timing {
                duration: time(1, rate as i32),
                presentation: time((began * 1e6) as i64, 1_000_000),
                decode: CMTime {
                    flags: CMTimeFlags::empty(),
                    ..time(0, 0)
                },
            };
            let mut description = null;
            let made = CMAudioFormatDescriptionCreate(
                null,
                &format,
                0,
                null,
                0,
                null,
                null,
                &mut description,
            );
            assert_eq!(made, 0);
            let mut sample = std::ptr::null_mut();
            let made = CMSampleBufferCreate(
                null,
                null,
                0,
                null,
                null,
                description,
                frames as isize,
                1,
                &timing,
                0,
                std::ptr::null(),
                &mut sample,
            );
            assert_eq!(made, 0);
            let filled =
                CMSampleBufferSetDataBufferFromAudioBufferList(sample, null, null, 0, &list);
            assert_eq!(filled, 0);
            let block = read_sound(sample);
            CFRelease(sample);
            CFRelease(description);
            block
        }
    }

    #[test]
    fn sound_is_read_left_and_right_with_its_time() {
        let left: Vec<f32> = (0..960).map(|n| n as f32 / 960.0).collect();
        let right: Vec<f32> = left.iter().map(|sample| -sample).collect();
        let both: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        for mut buffers in [vec![left, right], vec![both.clone()]] {
            let before = crate::clock::host_now_us();
            let block = heard(48_000, &mut buffers).unwrap();
            let after = crate::clock::host_now_us();
            assert_eq!(block.samples, both);
            assert_eq!(block.format, PcmFormat::STEREO_48K);
            // It began 20 ms before it was made.
            let began = block.capture_ts_us + 20_000;
            assert!(began + 2_000 >= before && began <= after + 2_000);
        }
    }

    #[test]
    fn broken_samples_are_silent_and_another_format_is_left() {
        let mut buffers = [vec![f32::NAN, 3.0], vec![f32::INFINITY, -3.0]];
        let block = heard(48_000, &mut buffers).unwrap();
        assert_eq!(block.samples, [0.0, 0.0, 1.0, -1.0]);
        assert!(heard(44_100, &mut buffers).is_none());
    }
}
