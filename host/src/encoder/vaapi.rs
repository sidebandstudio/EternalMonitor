//! Linux VA-API encoders take GPU surfaces. Convert the capture to NV12
//! through the regular scaler and upload into the encoder's pool. Create
//! both contexts inside the bounded open, so a bad driver cannot block a
//! first picture or stop the software fallback.
use ffmpeg_next::{codec::encoder::video, ffi, format::Pixel, frame::Video, Error};
use std::{ffi::CString, ptr};

fn check(rc: i32) -> Result<(), Error> {
    if rc < 0 {
        Err(rc.into())
    } else {
        Ok(())
    }
}

pub(super) fn configure(encoder: &mut video::Video) -> Result<(), Error> {
    let device = crate::gpu::linux::va_device()
        .map(CString::new)
        .transpose()
        .map_err(|_| Error::InvalidData)?;
    let mut driver = ptr::null_mut();
    let width = encoder.width() as i32;
    let height = encoder.height() as i32;
    // SAFETY: the driver owns the device. Allocating the frames context
    // takes its own reference to it, so release ours even on a failed
    // allocation. The codec context owns the pool from assignment onward,
    // including if initialization or opening the encoder fails.
    unsafe {
        check(ffi::av_hwdevice_ctx_create(
            &mut driver,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            device.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
            ptr::null_mut(),
            0,
        ))?;
        let pool = ffi::av_hwframe_ctx_alloc(driver);
        ffi::av_buffer_unref(&mut driver);
        if pool.is_null() {
            return Err(Error::Other {
                errno: libc::ENOMEM,
            });
        }
        (*encoder.as_mut_ptr()).hw_frames_ctx = pool;
        let frames = &mut *(*pool).data.cast::<ffi::AVHWFramesContext>();
        frames.format = Pixel::VAAPI.into();
        frames.sw_format = Pixel::NV12.into();
        frames.width = width;
        frames.height = height;
        frames.initial_pool_size = 8;
        check(ffi::av_hwframe_ctx_init(pool))?;
    }
    encoder.set_format(Pixel::VAAPI);
    Ok(())
}

pub(super) fn submit(encoder: &mut video::Encoder, frame: &Video) -> Result<(), Error> {
    let mut surface = Video::empty();
    // SAFETY: the VA-API encoder keeps its initialized pool until closed.
    // Both frames live through the transfer. send_frame takes any reference
    // it needs before the local surface is returned to the pool.
    unsafe {
        let pool = (*encoder.as_ptr()).hw_frames_ctx;
        if pool.is_null() || frame.format() != Pixel::NV12 {
            return Err(Error::InvalidData);
        }
        check(ffi::av_hwframe_get_buffer(pool, surface.as_mut_ptr(), 0))?;
        check(ffi::av_hwframe_transfer_data(
            surface.as_mut_ptr(),
            frame.as_ptr(),
            0,
        ))?;
        check(ffi::av_frame_copy_props(
            surface.as_mut_ptr(),
            frame.as_ptr(),
        ))?;
    }
    surface.set_kind(frame.kind());
    encoder.send_frame(&surface)
}
