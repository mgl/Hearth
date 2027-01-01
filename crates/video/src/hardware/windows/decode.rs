//! Decoding: Microsoft's transforms, which have the card do the work through
//! Direct3D. H.264's is part of Windows, AV1's and HEVC's are extensions that
//! most installations have. They would otherwise do it on the processor, in C:
//! they are used only with a card that decodes the codec.

use super::super::decode::from_nv12;
use super::super::{DecodeFilm, DecodeWith, OpenDecoder, OpenFilm, Sequence};
use super::{name, sample, subtype};
use crate::Codec;
use crate::foundation::{Started, two, why};
use crate::picture::I420;
use ::windows::Win32::Foundation::HMODULE;
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use ::windows::Win32::Graphics::Direct3D11::*;
use ::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use ::windows::Win32::Media::MediaFoundation::*;
use ::windows::core::{GUID, Interface};
use std::mem::ManuallyDrop;
use std::sync::Arc;

/// Any rate does: the transform only wants times that grow.
const EVERY: i64 = super::SECOND / 30;
const MILLISECOND: i64 = super::SECOND / 1000;

pub fn decoders(_: Codec) -> Vec<(String, OpenDecoder)> {
    let open = |s: &Sequence| {
        let transform = Transform::open(s, true)?;
        Ok(Box::new(transform) as Box<dyn DecodeWith>)
    };
    vec![("Direct3D 11".into(), Arc::new(open) as OpenDecoder)]
}

pub fn films(_: Codec) -> Vec<(String, OpenFilm)> {
    let open = |s: &Sequence| {
        let transform = Transform::open(s, false)?;
        Ok(Box::new(transform) as Box<dyn DecodeFilm>)
    };
    vec![("Direct3D 11".into(), Arc::new(open) as OpenFilm)]
}

struct Transform {
    transform: IMFTransform,
    size: (u32, u32),
    given: i64,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Where the processor reads pictures, and its size.
    readable: Option<(ID3D11Texture2D, (u32, u32))>,
    /// Of a film: the picture whose time was told.
    next: Option<IMFSample>,
    // last: what is above is released before
    _manager: IMFDXGIDeviceManager,
    _started: Started,
}

/// What a card says it can do.
fn profile(codec: Codec) -> GUID {
    match codec {
        Codec::Av1 => D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
        Codec::Hevc => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        Codec::H264 => D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
    }
}

/// The card, if it decodes this codec.
fn device(codec: Codec) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let (mut device, mut context) = (None, None);
    // SAFETY: plain calls, on objects that are held.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(why("Direct3D"))?;
        let device: ID3D11Device = device.ok_or("no Direct3D device")?;
        let video: ID3D11VideoDevice = device.cast().map_err(why("video"))?;
        let can = video.CheckVideoDecoderFormat(&profile(codec), DXGI_FORMAT_NV12);
        if !can.map_err(why("profiles"))?.as_bool() {
            return Err("the card does not decode it".into());
        }
        // the transform uses it from threads of its own
        let shared: ID3D11Multithread = device.cast().map_err(why("threads"))?;
        let _ = shared.SetMultithreadProtected(true);
        Ok((device, context.ok_or("no Direct3D context")?))
    }
}

impl Transform {
    /// `at_once`: each frame gives its picture, which none of a call lacks.
    fn open(s: &Sequence, at_once: bool) -> Result<Self, String> {
        let (codec, width, height) = (s.codec, s.width, s.height);
        let started = Started::new()?;
        let (device, context) = device(codec)?;
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype(codec),
        };
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        let found = super::list(MFT_CATEGORY_VIDEO_DECODER, flags, Some(&input), None)?;
        let found = found.first().ok_or("Windows has no extension for it")?;
        tracing::debug!("video: {} decodes", name(found));
        // SAFETY: plain calls, on objects that are held. The transform keeps
        // the manager, which it is given as an address, for itself.
        unsafe {
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(why("manager"))?;
            let manager = manager.ok_or("no manager")?;
            (manager.ResetDevice(&device, token)).map_err(why("manager"))?;
            let t: IMFTransform = found.ActivateObject().map_err(why("start"))?;
            let attributes = t.GetAttributes().map_err(why("attributes"))?;
            if attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err("the decoder does not use the card".into());
            }
            if at_once {
                // not all take it, and `check_decoder` sees
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .map_err(why("card"))?;
            let made = Self {
                transform: t,
                size: (width, height),
                given: 0,
                device,
                context,
                readable: None,
                next: None,
                _manager: manager,
                _started: started,
            };
            let frames = MFCreateMediaType().and_then(|t| {
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, two(width, height))?;
                Ok(t)
            });
            let frames = frames.map_err(why("type"))?;
            (made.transform.SetInputType(0, &frames, 0)).map_err(why("frames"))?;
            made.pictures()?;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                (made.transform.ProcessMessage(message, 0)).map_err(why("begin"))?;
            }
            Ok(made)
        }
    }

    /// Take the type of the pictures, once the transform knows it.
    fn pictures(&self) -> Result<(), String> {
        // SAFETY: plain calls, on objects that are held.
        unsafe {
            for i in 0.. {
                let t = self.transform.GetOutputAvailableType(0, i);
                let t = t.map_err(why("no NV12 pictures"))?;
                if t.GetGUID(&MF_MT_SUBTYPE) == Ok(MFVideoFormat_NV12) {
                    return (self.transform.SetOutputType(0, &t, 0)).map_err(why("pictures"));
                }
            }
        }
        Err("no NV12 pictures".into())
    }

    /// The picture it has, if any.
    fn take(&self) -> Result<Option<IMFSample>, String> {
        loop {
            // SAFETY: what the transform puts in `out` is taken out of it
            // once, whatever it answers.
            let (r, made) = unsafe {
                let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
                let r = self.transform.ProcessOutput(0, &mut out, &mut 0);
                let [out] = out;
                drop(ManuallyDrop::into_inner(out.pEvents));
                (r, ManuallyDrop::into_inner(out.pSample))
            };
            match r {
                Ok(()) => return made.ok_or("the decoder gave nothing".into()).map(Some),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.pictures()?,
                Err(e) => return Err(why("picture")(e)),
            }
        }
    }

    fn read(&mut self, made: &IMFSample, to: &mut I420) -> Result<(), String> {
        let on = why("reading the picture");
        // SAFETY: plain calls, on objects that are held; the mapped bytes are
        // read before they are given back.
        unsafe {
            let buffer = made.GetBufferByIndex(0).map_err(&on)?;
            let buffer: IMFDXGIBuffer = buffer.cast().map_err(&on)?;
            let mut texture: Option<ID3D11Texture2D> = None;
            (buffer.GetResource(&ID3D11Texture2D::IID, (&raw mut texture).cast())).map_err(&on)?;
            let texture = texture.ok_or("no picture")?;
            let index = buffer.GetSubresourceIndex().map_err(&on)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            let size = (desc.Width, desc.Height);
            if desc.Format != DXGI_FORMAT_NV12 || size.0 < self.size.0 || size.1 < self.size.1 {
                return Err("another kind of picture".into());
            }
            let readable = match &self.readable {
                Some((t, s)) if *s == size => t,
                _ => {
                    let mut made = None;
                    let desc = D3D11_TEXTURE2D_DESC {
                        MipLevels: 1,
                        ArraySize: 1,
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                        ..desc
                    };
                    (self.device.CreateTexture2D(&desc, None, Some(&mut made))).map_err(&on)?;
                    let made = made.ok_or("no room to read the picture")?;
                    &self.readable.insert((made, size)).0
                }
            };
            (self.context).CopySubresourceRegion(readable, 0, 0, 0, 0, &texture, index, None);
            let mut at = D3D11_MAPPED_SUBRESOURCE::default();
            (self
                .context
                .Map(readable, 0, D3D11_MAP_READ, 0, Some(&mut at)))
            .map_err(&on)?;
            let (stride, rows) = (at.RowPitch as usize, size.1 as usize);
            // the colors follow the rows of the texture, not of the picture
            let all = std::slice::from_raw_parts(at.pData.cast::<u8>(), stride * (rows + rows / 2));
            let (y, uv) = all.split_at(stride * rows);
            let r = from_nv12((y, stride), (uv, stride), self.size, to);
            self.context.Unmap(readable, 0);
            r
        }
    }
}

impl Transform {
    /// Give it a frame, whose picture will have this time.
    fn put(&self, frame: &[u8], time: i64) -> Result<(), String> {
        let len = u32::try_from(frame.len()).map_err(|e| e.to_string())?;
        // SAFETY: a locked buffer has the `len` bytes it was made with, and
        // nothing else uses it until it is unlocked.
        let given = unsafe {
            sample(len).and_then(|(sample, buffer)| {
                let mut at = std::ptr::null_mut();
                buffer.Lock(&mut at, None, None)?;
                std::slice::from_raw_parts_mut(at, frame.len()).copy_from_slice(frame);
                buffer.Unlock()?;
                buffer.SetCurrentLength(len)?;
                sample.SetSampleTime(time)?;
                sample.SetSampleDuration(EVERY)?;
                Ok(sample)
            })
        };
        let given = given.map_err(why("frame"))?;
        // SAFETY: a plain call, on objects that are held.
        unsafe { self.transform.ProcessInput(0, &given, 0) }.map_err(why("frame"))
    }

    fn tell(&self, message: MFT_MESSAGE_TYPE) -> Result<(), String> {
        // SAFETY: a plain call, for messages that come with nothing.
        unsafe { self.transform.ProcessMessage(message, 0) }.map_err(why("message"))
    }
}

impl DecodeWith for Transform {
    fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
        self.put(frame, self.given * EVERY)?;
        self.given += 1;
        let made = self.take()?.ok_or("the decoder keeps pictures for later")?;
        self.read(&made, to)?;
        match self.take()? {
            None => Ok(()),
            Some(_) => Err("two pictures for a frame".into()),
        }
    }
}

/// Its pictures come in the order in which they show.
impl DecodeFilm for Transform {
    fn give(&mut self, frame: &[u8], at: u64) -> Result<(), String> {
        let at = i64::try_from(at).map_err(|e| e.to_string())?;
        self.put(frame, at.saturating_mul(MILLISECOND))
    }

    fn next(&mut self) -> Result<Option<u64>, String> {
        // the transform may need its place
        self.next = None;
        let Some(made) = self.take()? else {
            return Ok(None);
        };
        // SAFETY: a plain call, on an object that is held.
        let time = unsafe { made.GetSampleTime() }.map_err(why("time"))?;
        self.next = Some(made);
        Ok(Some(u64::try_from(time).unwrap_or(0) / MILLISECOND as u64))
    }

    fn copy(&mut self, to: &mut I420) -> Result<(), String> {
        let made = self.next.take().ok_or("no picture")?;
        self.read(&made, to)
    }

    fn finish(&mut self) -> Result<(), String> {
        self.tell(MFT_MESSAGE_NOTIFY_END_OF_STREAM)?;
        self.tell(MFT_MESSAGE_COMMAND_DRAIN)
    }

    fn clear(&mut self) -> Result<(), String> {
        self.next = None;
        self.tell(MFT_MESSAGE_COMMAND_FLUSH)?;
        self.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM)
    }
}
