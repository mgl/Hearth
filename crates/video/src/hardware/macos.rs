//! VideoToolbox decodes AV1 on Macs with an M3 and later. No Mac encodes it.

use super::decode::from_nv12;
use super::{DecodeWith, Open, OpenDecoder, Sequence};
use crate::picture::I420;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, Type,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionCreate,
    kCMBlockBufferAssureMemoryNowFlag,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, kCMVideoCodecType_AV1,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTIsHardwareDecodeSupported,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;

pub fn encoders() -> Vec<(String, Open)> {
    Vec::new()
}

pub fn decoders() -> Vec<(String, OpenDecoder)> {
    // SAFETY: a plain call.
    if !unsafe { VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1) } {
        return Vec::new();
    }
    let open = |s: &Sequence| Ok(Box::new(Session::open(s)?) as Box<dyn DecodeWith>);
    vec![("VideoToolbox".into(), Arc::new(open) as OpenDecoder)]
}

struct Session {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
    /// `kCVPixelFormatType_…` of the pictures.
    pixels: u32,
    size: (u32, u32),
    /// Where the callback puts pictures: at an address of its own, which the
    /// session has.
    made: Box<Made>,
}

#[derive(Default)]
struct Made {
    pictures: Vec<CFRetained<CVPixelBuffer>>,
    error: Option<i32>,
}

/// What a call that makes something made.
///
/// # Safety
/// `made` is null, or a new object that nothing else releases.
unsafe fn made<T: Type>(what: &str, status: i32, made: *mut T) -> Result<CFRetained<T>, String> {
    match NonNull::new(made) {
        // SAFETY: see above.
        Some(p) if status == 0 => Ok(unsafe { CFRetained::from_raw(p) }),
        _ => Err(format!("{what}: error {status}")),
    }
}

fn done(what: &str, status: i32) -> Result<(), String> {
    match status {
        0 => Ok(()),
        e => Err(format!("{what}: error {e}")),
    }
}

/// How the video is described in files, `av1C`: what a decoder has to be able
/// to do, then the sequence header.
fn description(s: &Sequence) -> Vec<u8> {
    // version 1, and 4:2:0 of 8 bits, positions unknown
    let needs = [0x81, s.level, (s.tier as u8) << 7 | 0b1100, 0];
    [&needs[..], &s.header].concat()
}

impl Session {
    fn open(s: &Sequence) -> Result<Self, String> {
        let (width, height) = (s.width as i32, s.height as i32);
        let atom = CFDictionary::<CFString, CFType>::from_slices(
            &[&CFString::from_static_str("av1C")],
            &[&CFData::from_bytes(&description(s))],
        );
        // SAFETY: the keys are constants of the system.
        let (atoms, required, pixels_key) = unsafe {
            (
                kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                kCVPixelBufferPixelFormatTypeKey,
            )
        };
        let more = CFDictionary::<CFString, CFType>::from_slices(&[atoms], &[&atom]);
        let pixels = match s.colors.full {
            true => kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            false => kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        };
        let card = CFBoolean::new(true);
        let card = CFDictionary::<CFString, CFType>::from_slices(&[required], &[card]);
        let kind = CFNumber::new_i32(pixels as i32);
        let kind = CFDictionary::<CFString, CFType>::from_slices(&[pixels_key], &[&kind]);
        let mut made_in = Box::<Made>::default();
        let to = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(take),
            decompressionOutputRefCon: (&raw mut *made_in).cast(),
        };
        // SAFETY: valid pointers; the session keeps the address of `made_in`,
        // which stays until it is over.
        let (format, session) = unsafe {
            let mut format: *const CMFormatDescription = null();
            let status = CMVideoFormatDescriptionCreate(
                None,
                kCMVideoCodecType_AV1,
                width,
                height,
                Some(more.as_opaque()),
                NonNull::from(&mut format),
            );
            let format = made("format", status, format.cast_mut())?;
            let mut session = null_mut();
            let status = VTDecompressionSession::create(
                None,
                &format,
                Some(card.as_opaque()),
                Some(kind.as_opaque()),
                &to,
                NonNull::from(&mut session),
            );
            (format, made("decoder", status, session)?)
        };
        Ok(Self {
            session,
            format,
            pixels,
            size: (s.width, s.height),
            made: made_in,
        })
    }

    fn sample(&self, frame: &[u8]) -> Result<CFRetained<CMSampleBuffer>, String> {
        let len = frame.len();
        // SAFETY: valid pointers, and the block has the `len` bytes that are
        // copied to it.
        unsafe {
            let mut block = null_mut();
            let status = CMBlockBuffer::create_with_memory_block(
                None,
                null_mut(),
                len,
                None,
                null(),
                0,
                len,
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            );
            let block = made("block", status, block)?;
            let from = NonNull::from(frame).cast::<c_void>();
            let status = CMBlockBuffer::replace_data_bytes(from, &block, 0, len);
            done("block", status)?;
            let mut sample = null_mut();
            let status = CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&self.format),
                1,
                0,
                null(),
                1,
                &len,
                NonNull::from(&mut sample),
            );
            made("sample", status, sample)
        }
    }

    fn read(&self, p: &CVPixelBuffer, to: &mut I420) -> Result<(), String> {
        let size = (CVPixelBufferGetWidth(p), CVPixelBufferGetHeight(p));
        let ours = (self.size.0 as usize, self.size.1 as usize);
        if CVPixelBufferGetPixelFormatType(p) != self.pixels || size != ours {
            return Err("another kind of picture".into());
        }
        let only = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: a locked picture has its planes in memory, as many rows of
        // as many bytes as it says, until it is unlocked.
        unsafe {
            done("lock", CVPixelBufferLockBaseAddress(p, only))?;
            let plane = |i| {
                let at = CVPixelBufferGetBaseAddressOfPlane(p, i).cast::<u8>();
                let stride = CVPixelBufferGetBytesPerRowOfPlane(p, i);
                let len = stride * CVPixelBufferGetHeightOfPlane(p, i);
                let bytes = match at.is_null() {
                    true => &[],
                    false => std::slice::from_raw_parts(at, len),
                };
                (bytes, stride)
            };
            let r = from_nv12(plane(0), plane(1), self.size, to);
            CVPixelBufferUnlockBaseAddress(p, only);
            r
        }
    }
}

/// Gets the pictures.
///
/// # Safety
/// Called by a session of [`Session::open`].
unsafe extern "C-unwind" fn take(
    to: *mut c_void,
    _: *mut c_void,
    status: i32,
    _: VTDecodeInfoFlags,
    picture: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
    // SAFETY: the address given to the session, called within `decode_frame`
    // only, which it is not asked to return from before.
    let to = unsafe { &mut *to.cast::<Made>() };
    match NonNull::new(picture) {
        // SAFETY: a picture that is ours only once retained.
        Some(p) if status == 0 => to.pictures.push(unsafe { CFRetained::retain(p) }),
        _ => to.error = Some(status),
    }
}

impl DecodeWith for Session {
    fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
        // files have no temporal delimiters: they say that a frame starts
        let frame = frame.strip_prefix(&[0x12, 0]).unwrap_or(frame);
        let sample = self.sample(frame)?;
        // SAFETY: without flags, it calls back before it returns.
        let status = unsafe {
            (self.session).decode_frame(&sample, VTDecodeFrameFlags(0), null_mut(), null_mut())
        };
        let made = std::mem::take(&mut *self.made);
        done("frame", status)?;
        done("picture", made.error.unwrap_or(0))?;
        match &made.pictures[..] {
            [p] => self.read(p, to),
            all => Err(format!("{} pictures for a frame", all.len())),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: plain calls: nothing is called back after them.
        unsafe {
            self.session.wait_for_asynchronous_frames();
            self.session.invalidate();
        }
    }
}
