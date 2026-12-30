//! The encoders of NVIDIA, AMD, Intel and Qualcomm behind one interface, Media
//! Foundation: each driver installs a transform, which works at its own pace
//! and tells by events when it wants a picture and when it has a frame.

#![expect(unsafe_code, reason = "calls Media Foundation")]

mod decode;

pub use decode::decoders;

use super::{Backend, Encoder, Open};
use crate::Codec;
use crate::codec::Config;
use crate::picture::I420;
use ::windows::Win32::Media::MediaFoundation::*;
use ::windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use ::windows::Win32::System::Variant::VARIANT;
use ::windows::core::{GUID, Interface, PWSTR};
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longest wait for a driver, which has something to say for each picture.
const PATIENCE: Duration = Duration::from_millis(500);
/// Media Foundation's clock.
const SECOND: i64 = 10_000_000;

fn why(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {e}")
}

/// Media Foundation, for this thread.
struct Started;

impl Started {
    fn new() -> Result<Self, String> {
        // SAFETY: balanced by `drop`, on the same thread: neither this nor
        // what holds it can be sent to another.
        unsafe {
            (CoInitializeEx(None, COINIT_MULTITHREADED).ok()).map_err(why("COM"))?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                CoUninitialize();
                return Err(why("Media Foundation")(e));
            }
        }
        Ok(Self)
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: started by `new`.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

/// The transforms of a kind, the best first.
fn list(
    kind: GUID,
    flags: MFT_ENUM_FLAG,
    input: Option<*const MFT_REGISTER_TYPE_INFO>,
    output: Option<*const MFT_REGISTER_TYPE_INFO>,
) -> Result<Vec<IMFActivate>, String> {
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    // SAFETY: the list has `count` entries, each read once, and is freed once.
    unsafe {
        MFTEnumEx(kind, flags, input, output, &mut list, &mut count)
            .map_err(why("list of transforms"))?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        let all = (0..count as usize)
            .filter_map(|i| std::ptr::read(list.add(i)))
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(all)
    }
}

/// Video of this codec, as Media Foundation calls it.
fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::Av1 => MFVideoFormat_AV1,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::H264 => MFVideoFormat_H264,
    }
}

/// The transforms of the graphics cards that make this codec, the best first.
fn transforms(codec: Codec) -> Result<Vec<IMFActivate>, String> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    list(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(&output))
}

/// Two numbers in one attribute.
fn two(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

fn name(a: &IMFActivate) -> String {
    let (mut text, mut len) = (PWSTR::null(), 0);
    // SAFETY: the string is given by the call, read, then freed once.
    unsafe {
        match a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len) {
            Ok(()) => {
                let name = text.to_string().unwrap_or_default();
                CoTaskMemFree(Some(text.0.cast()));
                name
            }
            Err(_) => "an encoder without a name".into(),
        }
    }
}

pub fn encoders(codec: Codec) -> Vec<(String, Open)> {
    let names =
        Started::new().and_then(|_started| Ok(transforms(codec)?.iter().map(name).collect()));
    let names: Vec<String> = names.unwrap_or_else(|e| {
        tracing::info!("video: no graphics card: {e}");
        Vec::new()
    });
    (names.into_iter())
        .map(|wanted| {
            let which = wanted.clone();
            let open = move |c: Config| {
                let transform = Transform::open(&which, codec, c)?;
                Ok(Encoder::new(transform, codec, c))
            };
            (wanted, Arc::new(open) as Open)
        })
        .collect()
}

struct Transform {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    settings: ICodecAPI,
    codec: Codec,
    config: Config,
    /// Pictures it asked for and did not get yet.
    wanted: u32,
    /// Pictures given.
    given: i64,
    /// Size of the frames' buffers, unless the transform makes them.
    buffer: Option<u32>,
    // last: what is above is released before
    _started: Started,
}

impl Transform {
    fn open(wanted: &str, codec: Codec, config: Config) -> Result<Self, String> {
        let started = Started::new()?;
        let found = transforms(codec)?.into_iter().find(|a| name(a) == wanted);
        let found = found.ok_or("the encoder is gone")?;
        // SAFETY: plain calls, on objects that are held.
        let (transform, events, settings) = unsafe {
            let t: IMFTransform = found.ActivateObject().map_err(why("start"))?;
            let attributes = t.GetAttributes().map_err(why("attributes"))?;
            (attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)).map_err(why("unlock"))?;
            let events = t.cast().map_err(why("events"))?;
            let settings = t.cast().map_err(why("settings"))?;
            (t, events, settings)
        };
        let mut t = Self {
            transform,
            events,
            settings,
            codec,
            config,
            wanted: 0,
            given: 0,
            buffer: None,
            _started: started,
        };
        t.configure()?;
        Ok(t)
    }

    fn set(&self, what: &GUID, value: VARIANT) -> windows::core::Result<()> {
        // SAFETY: the value outlives the call, which copies it.
        unsafe { self.settings.SetValue(what, &value) }
    }

    fn configure(&mut self) -> Result<(), String> {
        let c = self.config;
        // a frame at once for each picture
        (self.set(&CODECAPI_AVLowLatencyMode, true.into())).map_err(why("low latency"))?;
        let cbr = eAVEncCommonRateControlMode_CBR.0 as u32;
        (self.set(&CODECAPI_AVEncCommonRateControlMode, cbr.into())).map_err(why("fixed rate"))?;
        (self.set(&CODECAPI_AVEncCommonMeanBitRate, c.bps.into())).map_err(why("rate"))?;
        // not all have these, and `check` sees what matters: key frames when
        // asked for only, a rate held over half a second, what is encoded
        for (what, value) in [
            (&CODECAPI_AVEncMPVGOPSize, u32::MAX),
            (&CODECAPI_AVEncCommonBufferSize, c.bps / 16),
            (&CODECAPI_AVEncMPVDefaultBPictureCount, 0),
        ] {
            if let Err(e) = self.set(what, value.into()) {
                tracing::debug!("video: the encoder refuses {what:?}: {e}");
            }
        }
        // the frames' type first: the pictures' depends on it
        // SAFETY: plain calls, on objects that are held.
        unsafe {
            let frames = self.video(&subtype(self.codec))?;
            (frames.SetUINT32(&MF_MT_AVG_BITRATE, c.bps)).map_err(why("rate"))?;
            let profile = match self.codec {
                Codec::Av1 => eAVEncAV1VProfile_Main_420_8.0,
                Codec::Hevc => eAVEncH265VProfile_Main_420_8.0,
                Codec::H264 => eAVEncH264VProfile_High.0,
            } as u32;
            (frames.SetUINT32(&MF_MT_VIDEO_PROFILE, profile)).map_err(why("profile"))?;
            (self.transform.SetOutputType(0, &frames, 0)).map_err(why("frames"))?;
            let pictures = self.video(&MFVideoFormat_NV12)?;
            (self.transform.SetInputType(0, &pictures, 0)).map_err(why("pictures"))?;
            self.read_buffer()?;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                (self.transform.ProcessMessage(message, 0)).map_err(why("begin"))?;
            }
        }
        Ok(())
    }

    /// A type of video, of our size, rate and colors.
    fn video(&self, format: &GUID) -> Result<IMFMediaType, String> {
        let c = self.config;
        // SAFETY: plain calls, on an object just made.
        let made = unsafe {
            MFCreateMediaType().and_then(|t| {
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, format)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, two(c.width, c.height))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, two(c.fps, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, two(1, 1))?;
                let whole = MFVideoInterlace_Progressive.0 as u32;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, whole)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                let range = MFNominalRange_16_235.0 as u32;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, range)?;
                Ok(t)
            })
        };
        made.map_err(why("type"))
    }

    fn read_buffer(&mut self) -> Result<(), String> {
        // SAFETY: a plain call.
        let info = unsafe { self.transform.GetOutputStreamInfo(0) }.map_err(why("buffers"))?;
        let gives =
            (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
        self.buffer = (info.dwFlags & gives == 0).then_some(info.cbSize);
        Ok(())
    }

    /// The next thing it says, `None` when it is a request for a picture or
    /// nothing of use; the frame if there is one.
    fn listen(&mut self, until: Instant) -> Result<Option<Vec<u8>>, String> {
        // no wait of its own, since a driver that hangs would hold us too
        let event = loop {
            // SAFETY: a plain call.
            match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => break event,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if Instant::now() > until {
                        return Err("the encoder does not answer".into());
                    }
                    std::thread::sleep(Duration::from_micros(500));
                }
                Err(e) => return Err(why("event")(e)),
            }
        };
        // SAFETY: plain calls, on an object that is held.
        let kind = unsafe {
            (event.GetStatus().and_then(|s| s.ok())).map_err(why("encoder"))?;
            event.GetType().map_err(why("event"))?
        };
        if kind == METransformNeedInput.0 as u32 {
            self.wanted += 1;
        } else if kind == METransformHaveOutput.0 as u32 {
            return self.frame();
        }
        Ok(None)
    }

    fn frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        // SAFETY: what the transform puts in `out` is taken out of it once,
        // whatever it answers.
        unsafe {
            let ours = match self.buffer {
                Some(size) => Some(sample(size).map_err(why("buffer"))?.0),
                None => None,
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(ours),
                ..Default::default()
            }];
            let mut status = 0;
            let r = self.transform.ProcessOutput(0, &mut out, &mut status);
            let [out] = out;
            let made = ManuallyDrop::into_inner(out.pSample);
            drop(ManuallyDrop::into_inner(out.pEvents));
            match r {
                Ok(()) => {
                    let made = made.ok_or("the encoder gave nothing")?;
                    read(&made).map(Some).map_err(why("frame"))
                }
                // it has more to say of its frames: it is asked again
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.transform.GetOutputAvailableType(0, 0);
                    let t = t.map_err(why("new type"))?;
                    (self.transform.SetOutputType(0, &t, 0)).map_err(why("new type"))?;
                    self.read_buffer()?;
                    Ok(None)
                }
                Err(e) => Err(why("frame")(e)),
            }
        }
    }

    fn picture(&self, p: &I420) -> windows::core::Result<IMFSample> {
        let (w, h) = (p.width as usize, p.height as usize);
        let len = w * h * 3 / 2;
        let every = SECOND / i64::from(self.config.fps);
        // SAFETY: a locked buffer has the `len` bytes it was made with, and
        // nothing else uses it until it is unlocked.
        unsafe {
            let (sample, buffer) = sample(len as u32)?;
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None)?;
            let nv12 = std::slice::from_raw_parts_mut(to, len);
            let (y, uv) = nv12.split_at_mut(w * h);
            y.copy_from_slice(&p.y[..w * h]);
            for (uv, (u, v)) in uv
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(p.u.iter().zip(&p.v))
            {
                *uv = [*u, *v];
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(len as u32)?;
            sample.SetSampleTime(self.given * every)?;
            sample.SetSampleDuration(every)?;
            Ok(sample)
        }
    }
}

/// A sample with a buffer of `len` bytes, all zero.
///
/// # Safety
/// Media Foundation is started.
unsafe fn sample(len: u32) -> windows::core::Result<(IMFSample, IMFMediaBuffer)> {
    // SAFETY: plain calls.
    unsafe {
        let (sample, buffer) = (MFCreateSample()?, MFCreateMemoryBuffer(len)?);
        let (mut data, mut max) = (std::ptr::null_mut(), 0);
        // it comes as it was: none of what was there may be read
        buffer.Lock(&mut data, Some(&mut max), None)?;
        if !data.is_null() {
            std::slice::from_raw_parts_mut(data, max as usize).fill(0);
        }
        buffer.Unlock()?;
        sample.AddBuffer(&buffer)?;
        Ok((sample, buffer))
    }
}

/// # Safety
/// `s` was given by a transform.
unsafe fn read(s: &IMFSample) -> windows::core::Result<Vec<u8>> {
    // SAFETY: a locked buffer has `len` bytes until it is unlocked.
    unsafe {
        let buffer = s.ConvertToContiguousBuffer()?;
        let (mut data, mut len) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let bytes = match data.is_null() {
            true => Vec::new(),
            false => std::slice::from_raw_parts(data, len as usize).to_vec(),
        };
        buffer.Unlock()?;
        Ok(bytes)
    }
}

impl Backend for Transform {
    fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
        let until = Instant::now() + PATIENCE;
        while self.wanted == 0 {
            if self.listen(until)?.is_some() {
                return Err("the encoder keeps frames for later".into());
            }
        }
        if key {
            let force = self.set(&CODECAPI_AVEncVideoForceKeyFrame, 1u32.into());
            force.map_err(why("key frame"))?;
        }
        let picture = self.picture(p).map_err(why("picture"))?;
        // SAFETY: a plain call, on objects that are held.
        unsafe { self.transform.ProcessInput(0, &picture, 0) }.map_err(why("picture"))?;
        self.wanted -= 1;
        self.given += 1;
        loop {
            if let Some(frame) = self.listen(until)? {
                return Ok(frame);
            }
        }
    }

    fn set_rate(&mut self, bps: u32) -> Result<(), String> {
        (self.set(&CODECAPI_AVEncCommonMeanBitRate, bps.into())).map_err(why("rate"))
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        // SAFETY: plain calls: some drivers keep a thread until they are told.
        unsafe {
            let _ = (self.transform).ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}
