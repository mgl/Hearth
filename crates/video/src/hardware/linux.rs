//! NVENC and NVDEC for the cards of NVIDIA, VA-API for the others. Their
//! libraries come with the driver and are looked for when needed: Hearth
//! starts without them.

use super::bits::Sequence;
use super::decode::from_nv12;
use super::{Backend, DecodeWith, Encoder, Open, OpenDecoder};
use crate::Codec;
use crate::codec::Config;
use crate::picture::I420;
use hwcodec::{EncoderConfig, HardwareEncoder, I420Frame, VideoEncoder, open_hardware_encoder};
use kodecs_nvenc::{cuda, decode as nvdec, encode as nvenc};
use kodecs_vaapi as va;
use std::num::NonZeroU32;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn encoders(codec: Codec) -> Vec<(String, Open)> {
    if codec == Codec::Av1 {
        return [HardwareEncoder::Nvenc, HardwareEncoder::Vaapi]
            .into_iter()
            .map(|which| {
                let open = move |c: Config| Ok(Encoder::new(Av1::open(which, c)?, codec, c));
                (which.to_string(), Arc::new(open) as Open)
            })
            .collect();
    }
    let nvenc = move |c: Config| Ok(Encoder::new(Nvenc::open(codec, c)?, codec, c));
    let vaapi = move |c: Config| Ok(Encoder::new(Vaapi::open(codec, c)?, codec, c));
    vec![
        ("NVENC".into(), Arc::new(nvenc) as Open),
        ("VA-API".into(), Arc::new(vaapi) as Open),
    ]
}

pub fn decoders(codec: Codec) -> Vec<(String, OpenDecoder)> {
    let nvdec = move |s: &Sequence| {
        let d = Nvdec::open(codec, (s.width, s.height))?;
        Ok(Box::new(d) as Box<dyn DecodeWith>)
    };
    let mut all = vec![("NVDEC".into(), Arc::new(nvdec) as OpenDecoder)];
    // our decoder reads AV1 where VA-API is all there is
    if let Some(codec) = va_codec(codec) {
        let vaapi = move |_: &Sequence| {
            let config = va::decode::Config {
                codec,
                device: None,
            };
            let d = va::decode::Decoder::new(config).map_err(text)?;
            Ok(Box::new(d) as Box<dyn DecodeWith>)
        };
        all.push(("VA-API".into(), Arc::new(vaapi)));
    }
    all
}

fn va_codec(codec: Codec) -> Option<va::Codec> {
    match codec {
        Codec::Av1 => None,
        Codec::Hevc => Some(va::Codec::H265),
        Codec::H264 => Some(va::Codec::H264),
    }
}

/// Encodes AV1, with either.
struct Av1 {
    encoder: Box<dyn VideoEncoder>,
    /// Pictures given, which are the clock of the driver.
    given: i64,
}

impl Av1 {
    fn open(which: HardwareEncoder, c: Config) -> Result<Self, String> {
        let mut config = EncoderConfig::new(c.width, c.height, c.fps, c.bps / 1000);
        // the relay drops no frame by itself
        config.temporal_layers = Some(1);
        let encoder = open_hardware_encoder(which, hwcodec::Codec::Av1, config).map_err(text)?;
        Ok(Self { encoder, given: 0 })
    }
}

impl Backend for Av1 {
    fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
        let (y, uv) = (
            (p.width * p.height) as usize,
            (p.width * p.height / 4) as usize,
        );
        let data = [&p.y[..y], &p.u[..uv], &p.v[..uv]].concat();
        let frame = I420Frame::new(p.width, p.height, data).map_err(text)?;
        let made = self.encoder.encode(&frame, self.given, key).map_err(text)?;
        self.given += 1;
        match &made[..] {
            [one] => Ok(one.data.clone()),
            _ => Err(format!("{} frames for a picture", made.len())),
        }
    }

    fn set_rate(&mut self, bps: u32) -> Result<(), String> {
        self.encoder.set_bitrate((bps / 1000).max(1)).map_err(text)
    }
}

/// What cards take: the two colors together.
fn to_nv12(p: &I420, to: &mut Vec<u8>) {
    let (y, uv) = (
        (p.width * p.height) as usize,
        (p.width * p.height / 4) as usize,
    );
    to.clear();
    to.extend(&p.y[..y]);
    to.extend(p.u[..uv].iter().zip(&p.v).flat_map(|(u, v)| [*u, *v]));
}

/// Encodes HEVC and H.264 on a card of NVIDIA.
struct Nvenc {
    encoder: nvenc::Encoder,
    /// The picture, on the card.
    input: cuda::Buffer,
    nv12: Vec<u8>,
}

impl Nvenc {
    fn open(codec: Codec, c: Config) -> Result<Self, String> {
        let card = cuda::open(0).map_err(text)?;
        let size = cuda::Size::new(c.width, c.height);
        let codec = match codec {
            Codec::Hevc => nvenc::Codec::H265,
            _ => nvenc::Codec::H264(nvenc::Profile::High),
        };
        let rate = nvenc::Rate::Constant {
            bitrate: c.bps,
            // half a second: a key frame takes much more than the others
            buffer: c.bps / 2,
        };
        let fps = nvenc::Framerate::new(c.fps, 1);
        let config = nvenc::Config::new(codec, size, fps, rate, nvenc::Color::BT709);
        Ok(Self {
            encoder: nvenc::Encoder::open(&card, &config).map_err(text)?,
            input: cuda::Buffer::new(&card, size).map_err(text)?,
            nv12: Vec::new(),
        })
    }
}

impl Backend for Nvenc {
    fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
        to_nv12(p, &mut self.nv12);
        self.input.upload(&self.nv12).map_err(text)?;
        let force = match key {
            true => nvenc::Force::Idr,
            false => nvenc::Force::None,
        };
        let made = self.encoder.encode(&self.input, force).map_err(text)?;
        Ok(made.data)
    }

    fn set_rate(&mut self, bps: u32) -> Result<(), String> {
        self.encoder.set_bitrate(bps).map_err(text)
    }
}

/// Encodes HEVC and H.264 on the other cards.
struct Vaapi {
    encoder: va::encode::Encoder,
    nv12: Vec<u8>,
}

impl Vaapi {
    fn open(codec: Codec, c: Config) -> Result<Self, String> {
        let config = va::encode::Config {
            codec: va_codec(codec).ok_or("not with VA-API")?,
            width: c.width,
            height: c.height,
            framerate: c.fps,
            bitrate: rate(c.bps),
            // key frames are asked for
            gop: NonZeroU32::MAX,
            qp: None,
            device: None,
            color: va::Color::BT709,
        };
        Ok(Self {
            encoder: va::encode::Encoder::new(config).map_err(text)?,
            nv12: Vec::new(),
        })
    }
}

fn rate(bps: u32) -> NonZeroU32 {
    NonZeroU32::new(bps).unwrap_or(NonZeroU32::MIN)
}

impl Backend for Vaapi {
    fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
        to_nv12(p, &mut self.nv12);
        let made = self.encoder.encode_nv12(&self.nv12, key).map_err(text)?;
        Ok(made.data)
    }

    fn set_rate(&mut self, bps: u32) -> Result<(), String> {
        self.encoder.set_bitrate(rate(bps));
        Ok(())
    }
}

/// Decodes on a card of NVIDIA.
struct Nvdec(nvdec::Decoder);

impl Nvdec {
    fn open(codec: Codec, (width, height): (u32, u32)) -> Result<Self, String> {
        let mut config = nvdec::Config::new(match codec {
            Codec::Av1 => nvdec::Codec::Av1,
            Codec::Hevc => nvdec::Codec::H265,
            Codec::H264 => nvdec::Codec::H264,
        });
        config.size = Some(cuda::Size::new(width, height));
        let card = cuda::open(0).map_err(text)?;
        nvdec::Decoder::open(&card, &config).map(Self).map_err(text)
    }
}

/// The only picture of a frame, tightly packed.
fn one(
    mut made: impl Iterator<Item = Result<((u32, u32), Vec<u8>), String>>,
    to: &mut I420,
) -> Result<(), String> {
    let (Some(picture), None) = (made.next(), made.next()) else {
        return Err("not one picture for a frame".into());
    };
    let ((w, h), nv12) = picture?;
    let row = w as usize;
    let (y, uv) = nv12
        .split_at_checked(row * h as usize)
        .ok_or("the picture is not whole")?;
    from_nv12((y, row), (uv, row), (w, h), to)
}

/// These libraries read what others send: a panic there is an error like the
/// others, after which the decoder is thrown away.
fn caught<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("the decoder panicked".into()))
}

impl DecodeWith for Nvdec {
    fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
        caught(|| {
            self.0.decode(frame, 0).map_err(text)?;
            let made = std::iter::from_fn(|| self.0.receive()).map(|p| {
                let size = (p.buffer.width(), p.buffer.height());
                Ok((size, p.buffer.download().map_err(text)?))
            });
            one(made, to)
        })
    }
}

impl DecodeWith for va::decode::Decoder {
    fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
        caught(|| {
            let made = Self::decode(self, frame, 0).map_err(text)?;
            one(
                made.into_iter().map(|p| Ok(((p.width, p.height), p.data))),
                to,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_go_to_the_card_and_back() {
        let ours = I420 {
            width: 4,
            height: 2,
            // the planes may be longer than the picture
            y: vec![1, 2, 3, 4, 5, 6, 7, 8, 0],
            u: vec![10, 11, 0],
            v: vec![20, 21, 0],
        };
        let mut nv12 = vec![9; 3];
        to_nv12(&ours, &mut nv12);
        assert_eq!(nv12, [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21]);

        let mut back = I420::default();
        let made = || Ok(((4, 2), nv12.clone()));
        one([made()].into_iter(), &mut back).unwrap();
        assert_eq!((back.width, back.height), (4, 2));
        assert_eq!((&back.y[..], &back.u[..]), (&ours.y[..8], &ours.u[..2]));
        assert_eq!(back.v, ours.v[..2]);

        assert!(one([].into_iter(), &mut back).is_err());
        assert!(one([made(), made()].into_iter(), &mut back).is_err());
        assert!(one([Ok(((4, 4), nv12.clone()))].into_iter(), &mut back).is_err());
        assert!(one([Err("lost".into())].into_iter(), &mut back).is_err());
    }

    #[test]
    fn a_decoder_that_panics_makes_an_error() {
        assert_eq!(caught(|| Ok(1)), Ok(1));
        assert!(caught::<()>(|| panic!("a flaw")).is_err());
    }

    #[test]
    fn each_codec_has_its_ways() {
        let names = |all: Vec<(String, OpenDecoder)>| -> Vec<String> {
            all.into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(names(decoders(Codec::Av1)), ["NVDEC"]);
        for codec in [Codec::Hevc, Codec::H264] {
            assert_eq!(names(decoders(codec)), ["NVDEC", "VA-API"]);
        }
        for codec in Codec::ALL {
            assert_eq!(encoders(codec).len(), 2);
        }
        assert_eq!([rate(0).get(), rate(5).get()], [1, 5]);
    }
}
