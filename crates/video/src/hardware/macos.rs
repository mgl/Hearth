//! VideoToolbox. Every Mac encodes and decodes H.264 and HEVC; those with an
//! M3 and later decode AV1, and none encodes it.

#![expect(unsafe_code, reason = "calls VideoToolbox")]

mod encode;

pub use encode::encoders;

use super::decode::from_nv12;
use super::{DecodeFilm, DecodeWith, OpenDecoder, OpenFilm, Sequence, nal};
use crate::Codec;
use crate::picture::I420;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, Type,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionCreate,
    CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets, kCMBlockBufferAssureMemoryNowFlag,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, kCMVideoCodecType_AV1,
    kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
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
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut, without_provenance_mut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Video of this codec, as the system calls it.
fn codec_type(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 => kCMVideoCodecType_AV1,
        Codec::Hevc => kCMVideoCodecType_HEVC,
        Codec::H264 => kCMVideoCodecType_H264,
    }
}

pub fn decoders(codec: Codec) -> Vec<(String, OpenDecoder)> {
    // SAFETY: a plain call.
    if !unsafe { VTIsHardwareDecodeSupported(codec_type(codec)) } {
        return Vec::new();
    }
    let open = |s: &Sequence| Ok(Box::new(Session::open(s)?) as Box<dyn DecodeWith>);
    vec![("VideoToolbox".into(), Arc::new(open) as OpenDecoder)]
}

pub fn films(codec: Codec) -> Vec<(String, OpenFilm)> {
    // SAFETY: a plain call.
    if !unsafe { VTIsHardwareDecodeSupported(codec_type(codec)) } {
        return Vec::new();
    }
    let open = |s: &Sequence| Ok(Box::new(Session::open(s)?) as Box<dyn DecodeFilm>);
    vec![("VideoToolbox".into(), Arc::new(open) as OpenFilm)]
}

struct Session {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
    codec: Codec,
    /// `kCVPixelFormatType_…` of the pictures.
    pixels: u32,
    size: (u32, u32),
    /// Where the callback puts pictures, from whichever thread the system
    /// calls it: at an address of its own, which the session has.
    made: Box<Mutex<Made>>,
    /// Of a film: the picture whose time was told.
    next: Option<(CFRetained<CVPixelBuffer>, u64)>,
}

#[derive(Default)]
struct Made {
    /// The oldest first, each with what came with its frame.
    pictures: VecDeque<(CFRetained<CVPixelBuffer>, u64)>,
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

/// The video, for a decoder.
fn format(s: &Sequence) -> Result<CFRetained<CMFormatDescription>, String> {
    let mut format: *const CMFormatDescription = null();
    let to = NonNull::from(&mut format);
    if s.codec == Codec::Av1 {
        let atom = CFDictionary::<CFString, CFType>::from_slices(
            &[&CFString::from_static_str("av1C")],
            &[&CFData::from_bytes(&description(s))],
        );
        // SAFETY: a constant of the system.
        let atoms = unsafe { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms };
        let more = CFDictionary::<CFString, CFType>::from_slices(&[atoms], &[&atom]);
        let (width, height) = (s.width as i32, s.height as i32);
        // SAFETY: valid pointers.
        return unsafe {
            let status = CMVideoFormatDescriptionCreate(
                None,
                kCMVideoCodecType_AV1,
                width,
                height,
                Some(more.as_opaque()),
                to,
            );
            made("format", status, format.cast_mut())
        };
    }
    let sets: Vec<&[u8]> = nal::units(&s.header).collect();
    let mut at: Vec<NonNull<u8>> = sets.iter().map(|s| NonNull::from(*s).cast()).collect();
    let mut sizes: Vec<usize> = sets.iter().map(|s| s.len()).collect();
    if sets.is_empty() {
        return Err("no parameters".into());
    }
    let (at, sizes) = (NonNull::from(&mut at[0]), NonNull::from(&mut sizes[0]));
    // SAFETY: as many pointers and sizes as it says, of bytes that are held;
    // lengths of 4 bytes, as `nal::with_lengths` writes them.
    unsafe {
        let status = match s.codec {
            Codec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                None,
                sets.len(),
                at,
                sizes,
                4,
                None,
                to,
            ),
            _ => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                sets.len(),
                at,
                sizes,
                4,
                to,
            ),
        };
        made("format", status, format.cast_mut())
    }
}

impl Session {
    fn open(s: &Sequence) -> Result<Self, String> {
        // SAFETY: the keys are constants of the system.
        let (required, pixels_key) = unsafe {
            (
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                kCVPixelBufferPixelFormatTypeKey,
            )
        };
        let pixels = match s.colors.full {
            true => kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            false => kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        };
        let card = CFBoolean::new(true);
        let card = CFDictionary::<CFString, CFType>::from_slices(&[required], &[card]);
        let kind = CFNumber::new_i32(pixels as i32);
        let kind = CFDictionary::<CFString, CFType>::from_slices(&[pixels_key], &[&kind]);
        let made_in = Box::<Mutex<Made>>::default();
        let to = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(take),
            decompressionOutputRefCon: (&raw const *made_in).cast_mut().cast(),
        };
        let format = format(s)?;
        // SAFETY: valid pointers; the session keeps the address of `made_in`,
        // which stays until it is over.
        let session = unsafe {
            let mut session = null_mut();
            let status = VTDecompressionSession::create(
                None,
                &format,
                Some(card.as_opaque()),
                Some(kind.as_opaque()),
                &to,
                NonNull::from(&mut session),
            );
            made("decoder", status, session)?
        };
        Ok(Self {
            session,
            format,
            codec: s.codec,
            pixels,
            size: (s.width, s.height),
            made: made_in,
            next: None,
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
    with: *mut c_void,
    status: i32,
    _: VTDecodeInfoFlags,
    picture: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
    // SAFETY: null, or the address given to the session, which is over before
    // what is there goes. It is only read here, and what it holds is locked.
    let Some(to) = (unsafe { to.cast::<Mutex<Made>>().as_ref() }) else {
        return;
    };
    let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
    match NonNull::new(picture) {
        // SAFETY: a picture that is ours only once retained.
        Some(p) if status == 0 => {
            let p = unsafe { CFRetained::retain(p) };
            to.pictures.push_back((p, with.addr() as u64));
        }
        _ => to.error = Some(status),
    }
}

impl Session {
    /// Decode a frame. Its picture is in `made` once this returns, with
    /// `with`.
    fn put(&mut self, frame: &[u8], with: u64) -> Result<(), String> {
        let sample = match self.codec {
            // files have no temporal delimiters: they say that a frame starts
            Codec::Av1 => self.sample(frame.strip_prefix(&[0x12, 0]).unwrap_or(frame)),
            other => self.sample(&nal::with_lengths(other, frame)),
        }?;
        // a number, which the callback gets as it is
        let with = without_provenance_mut(with as usize);
        // SAFETY: without flags, it calls back before it returns; nothing
        // reads what `with` would point to.
        let status = unsafe {
            (self.session).decode_frame(&sample, VTDecodeFrameFlags(0), with, null_mut())
        };
        done("frame", status)?;
        done("picture", self.made().error.take().unwrap_or(0))
    }

    fn made(&self) -> MutexGuard<'_, Made> {
        self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl DecodeWith for Session {
    fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
        self.put(frame, 0)?;
        let made = std::mem::take(&mut self.made().pictures);
        match made.len() {
            1 => self.read(&made[0].0, to),
            n => Err(format!("{n} pictures for a frame")),
        }
    }
}

/// Its pictures come in the order of the frames.
impl DecodeFilm for Session {
    fn give(&mut self, frame: &[u8], at: u64) -> Result<(), String> {
        self.put(frame, at)
    }

    fn next(&mut self) -> Result<Option<u64>, String> {
        let next = self.made().pictures.pop_front();
        self.next = next;
        Ok(self.next.as_ref().map(|(_, at)| *at))
    }

    fn copy(&mut self, to: &mut I420) -> Result<(), String> {
        let (p, _) = self.next.take().ok_or("no picture")?;
        self.read(&p, to)
    }

    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.next = None;
        *self.made() = Made::default();
        Ok(())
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
