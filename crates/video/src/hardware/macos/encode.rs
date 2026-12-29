//! Encoding, one frame at a time.

use super::super::{Backend, Encoder, Open, nal};
use super::{codec_type, done, made};
use crate::Codec;
use crate::codec::Config;
use crate::picture::I420;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMTimeInvalid,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVImageBufferColorPrimaries_ITU_R_709_2,
    kCVImageBufferTransferFunction_ITU_R_709_2, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ColorPrimaries, kVTCompressionPropertyKey_DataRateLimits,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
    kVTEncodeFrameOptionKey_ForceKeyFrame, kVTProfileLevel_H264_High_AutoLevel,
    kVTProfileLevel_HEVC_Main_AutoLevel,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::{Arc, Mutex, PoisonError};

pub fn encoders(codec: Codec) -> Vec<(String, Open)> {
    if codec == Codec::Av1 {
        return Vec::new();
    }
    let open = move |c: Config| Ok(Encoder::new(Session::open(codec, c)?, codec, c));
    vec![("VideoToolbox".into(), Arc::new(open) as Open)]
}

struct Session {
    session: CFRetained<VTCompressionSession>,
    codec: Codec,
    config: Config,
    given: i64,
    made: Box<Frames>,
}

/// Where the callback puts frames, from a thread of the system: at an address
/// of its own, which the session has.
struct Frames {
    codec: Codec,
    all: Mutex<Vec<Result<Vec<u8>, String>>>,
}

impl Session {
    fn open(codec: Codec, config: Config) -> Result<Self, String> {
        // SAFETY: a constant of the system.
        let required =
            unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder };
        let card = CFBoolean::new(true);
        let card = CFDictionary::<CFString, CFType>::from_slices(&[required], &[card]);
        let frames = Box::new(Frames {
            codec,
            all: Mutex::default(),
        });
        let mut session = null_mut();
        // SAFETY: valid pointers; the session keeps the address of `frames`,
        // which stays until it is over.
        let session = unsafe {
            let status = VTCompressionSession::create(
                None,
                config.width as i32,
                config.height as i32,
                codec_type(codec),
                Some(card.as_opaque()),
                None,
                None,
                Some(take),
                (&raw const *frames).cast_mut().cast(),
                NonNull::from(&mut session),
            );
            made("encoder", status, session)?
        };
        let s = Self {
            session,
            codec,
            config,
            given: 0,
            made: frames,
        };
        s.configure()?;
        Ok(s)
    }

    fn set(&self, what: &CFString, value: &CFType) -> Result<(), String> {
        // SAFETY: a plain call, on objects that are held.
        let status = unsafe { VTSessionSetProperty(&self.session, what, Some(value)) };
        done(&what.to_string(), status)
    }

    fn configure(&self) -> Result<(), String> {
        // SAFETY: constants of the system.
        unsafe {
            self.set(kVTCompressionPropertyKey_RealTime, CFBoolean::new(true))?;
            let reorder = kVTCompressionPropertyKey_AllowFrameReordering;
            self.set(reorder, CFBoolean::new(false))?;
            let profile = match self.codec {
                Codec::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
                _ => kVTProfileLevel_H264_High_AutoLevel,
            };
            self.set(kVTCompressionPropertyKey_ProfileLevel, profile)?;
            // `check` sees what matters
            let _ = self.set(
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                &CFNumber::new_i32(i32::MAX),
            );
            let _ = self.set(
                kVTCompressionPropertyKey_ExpectedFrameRate,
                &CFNumber::new_i32(self.config.fps as i32),
            );
            for (what, ours) in [
                (
                    kVTCompressionPropertyKey_ColorPrimaries,
                    kCVImageBufferColorPrimaries_ITU_R_709_2,
                ),
                (
                    kVTCompressionPropertyKey_TransferFunction,
                    kCVImageBufferTransferFunction_ITU_R_709_2,
                ),
                (
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                ),
            ] {
                self.set(what, ours)?;
            }
        }
        self.rate(self.config.bps)
    }

    fn rate(&self, bps: u32) -> Result<(), String> {
        // bytes, then seconds: half as much again, over half a second
        let most = [
            CFNumber::new_i64(i64::from(bps) * 3 / 32),
            CFNumber::new_f64(0.5),
        ];
        let most = CFArray::from_retained_objects(&most);
        // SAFETY: constants of the system.
        unsafe {
            let bps = CFNumber::new_i32(bps as i32);
            self.set(kVTCompressionPropertyKey_AverageBitRate, &bps)?;
            // not all encoders have it
            let _ = self.set(kVTCompressionPropertyKey_DataRateLimits, &most);
        }
        Ok(())
    }

    fn picture(&self, p: &I420) -> Result<CFRetained<CVPixelBuffer>, String> {
        let (w, h) = (p.width as usize, p.height as usize);
        let none = CVPixelBufferLockFlags(0);
        // SAFETY: valid pointers; a locked picture has its planes in memory, as
        // many rows of as many bytes as it says, until it is unlocked.
        unsafe {
            let mut picture = null_mut();
            let status = CVPixelBufferCreate(
                None,
                w,
                h,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::from(&mut picture),
            );
            let picture = made("picture", status, picture)?;
            done("lock", CVPixelBufferLockBaseAddress(&picture, none))?;
            let plane = |i, rows: usize| {
                let at = CVPixelBufferGetBaseAddressOfPlane(&picture, i).cast::<u8>();
                let stride = CVPixelBufferGetBytesPerRowOfPlane(&picture, i);
                match at.is_null() || stride < w {
                    true => None,
                    false => Some((std::slice::from_raw_parts_mut(at, stride * rows), stride)),
                }
            };
            let planes = plane(0, h).zip(plane(1, h / 2));
            let whole = planes.is_some();
            if let Some(((y, y_stride), (uv, uv_stride))) = planes {
                for (to, from) in y.chunks_mut(y_stride).zip(p.y.chunks_exact(w)) {
                    to[..w].copy_from_slice(from);
                }
                let colors = p.u.chunks_exact(w / 2).zip(p.v.chunks_exact(w / 2));
                for (to, (u, v)) in uv.chunks_mut(uv_stride).zip(colors) {
                    let pairs = to[..w].as_chunks_mut::<2>().0.iter_mut();
                    for (to, (u, v)) in pairs.zip(u.iter().zip(v)) {
                        *to = [*u, *v];
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(&picture, none);
            whole
                .then_some(picture)
                .ok_or("a picture without room".into())
        }
    }
}

/// Gets the frames.
///
/// # Safety
/// Called by a session of [`Session::open`].
unsafe extern "C-unwind" fn take(
    to: *mut c_void,
    _: *mut c_void,
    status: i32,
    _: VTEncodeInfoFlags,
    frame: *mut CMSampleBuffer,
) {
    // SAFETY: the address given to the session, which is over before it goes.
    let to = unsafe { &*to.cast::<Frames>() };
    let frame = match NonNull::new(frame) {
        // SAFETY: a frame that stays for the time of this call.
        Some(f) if status == 0 => read(to.codec, unsafe { f.as_ref() }),
        _ => Err(format!("frame: error {status}")),
    };
    (to.all.lock().unwrap_or_else(PoisonError::into_inner)).push(frame);
}

/// With start codes, and the parameter sets of a key frame, which the system
/// keeps apart.
fn read(codec: Codec, frame: &CMSampleBuffer) -> Result<Vec<u8>, String> {
    // SAFETY: plain calls; the bytes are copied to as much room.
    let data = unsafe {
        let block = frame.data_buffer().ok_or("a frame without data")?;
        let mut data = vec![0u8; block.data_length()];
        let to = NonNull::from(&mut data[..]).cast::<c_void>();
        done("frame", block.copy_data_bytes(0, data.len(), to))?;
        data
    };
    let data = nal::with_start_codes(&data).ok_or("a frame that is not whole")?;
    if nal::is_key(codec, &data) != Some(true) {
        return Ok(data);
    }
    // SAFETY: a plain call.
    let format = unsafe { frame.format_description() }.ok_or("a frame without a format")?;
    let mut out = Vec::new();
    let mut count = 1;
    let mut i = 0;
    while i < count {
        let set = parameters(codec, &format, i, &mut count)?;
        out.extend(nal::START);
        out.extend(set);
        i += 1;
    }
    out.extend(data);
    Ok(out)
}

/// A parameter set, and how many there are.
fn parameters<'a>(
    codec: Codec,
    format: &'a CMFormatDescription,
    index: usize,
    count: &mut usize,
) -> Result<&'a [u8], String> {
    let get = match codec {
        Codec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
        _ => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    };
    let (mut at, mut len) = (null(), 0);
    // SAFETY: valid pointers; the bytes belong to the format, and stay with it.
    unsafe {
        let status = get(format, index, &mut at, &mut len, count, null_mut());
        done("parameters", status)?;
        match at.is_null() {
            true => Err("no parameters".into()),
            false => Ok(std::slice::from_raw_parts(at, len)),
        }
    }
}

impl Backend for Session {
    fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
        let picture = self.picture(p)?;
        // SAFETY: a constant of the system.
        let force = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
        let how = CFDictionary::<CFString, CFType>::from_slices(&[force], &[CFBoolean::new(key)]);
        // SAFETY: plain calls, on objects that are held; the second one waits
        // for all frames, so that none is late.
        unsafe {
            let time = CMTime::new(self.given, self.config.fps as i32);
            let status = (self.session).encode_frame(
                &picture,
                time,
                kCMTimeInvalid,
                Some(how.as_opaque()),
                null_mut(),
                null_mut(),
            );
            done("picture", status)?;
            done("frames", self.session.complete_frames(kCMTimeInvalid))?;
        }
        self.given += 1;
        let mut all = (self.made.all.lock()).unwrap_or_else(PoisonError::into_inner);
        match (all.pop(), all.len()) {
            (Some(frame), 0) => frame,
            (_, others) => {
                all.clear();
                Err(format!("{others} other frames for a picture"))
            }
        }
    }

    fn set_rate(&mut self, bps: u32) -> Result<(), String> {
        self.rate(bps)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: plain calls: nothing is called back after them.
        unsafe {
            self.session.complete_frames(kCMTimeInvalid);
            self.session.invalidate();
        }
    }
}
