//! Decodes an H.264 file (Annex B) with the graphics card, through VA-API and
//! cros-codecs, and writes its pictures as I420 to a file.
//!
//!   essai-vaapi <in.h264> <out.yuv> [device, default /dev/dri/renderD128]

use cros_codecs::decoder::stateless::h264::H264;
use cros_codecs::decoder::stateless::{DecodeError, StatelessDecoder, StatelessVideoDecoder};
use cros_codecs::decoder::{DecodedHandle, DecoderEvent};
use cros_codecs::video_frame::gbm_video_frame::{GbmDevice, GbmUsage, GbmVideoFrame};
use cros_codecs::video_frame::VideoFrame;
use cros_codecs::{BlockingMode, Fourcc, Resolution};
use std::io::Write;
use std::sync::Arc;

type Decoder = StatelessDecoder<H264, cros_codecs::backend::vaapi::decoder::VaapiBackend<GbmVideoFrame>>;

struct Out {
    file: std::fs::File,
    pictures: usize,
}

impl Out {
    fn picture(&mut self, frame: &GbmVideoFrame) -> anyhow::Result<()> {
        let Resolution { width, height } = frame.resolution();
        let (w, h) = (width as usize, height as usize);
        let pitch = frame.get_plane_pitch();
        let map = frame.map().map_err(anyhow::Error::msg)?;
        let planes = map.get();
        if self.pictures == 0 {
            eprintln!(
                "first picture: {w}x{h}, fourcc {:?}, {} planes, pitches {:?}, sizes {:?}",
                frame.fourcc(),
                planes.len(),
                pitch,
                planes.iter().map(|p| p.len()).collect::<Vec<_>>()
            );
        }
        anyhow::ensure!(planes.len() >= 2, "not NV12: {} planes", planes.len());
        let mut i420 = Vec::with_capacity(w * h * 3 / 2);
        for row in planes[0].chunks(pitch[0]).take(h) {
            i420.extend(&row[..w]);
        }
        let (mut u, mut v) = (Vec::new(), Vec::new());
        for row in planes[1].chunks(pitch[1]).take(h / 2) {
            for pair in row[..w].chunks(2) {
                u.push(pair[0]);
                v.push(pair[1]);
            }
        }
        i420.extend(u);
        i420.extend(v);
        self.file.write_all(&i420)?;
        self.pictures += 1;
        Ok(())
    }
}

fn events(d: &mut Decoder, out: &mut Out) -> anyhow::Result<()> {
    while let Some(event) = d.next_event() {
        match event {
            DecoderEvent::FormatChanged => {
                eprintln!("format: {:?}", d.stream_info());
            }
            DecoderEvent::FrameReady(handle) => {
                handle.sync()?;
                out.picture(&handle.video_frame())?;
            }
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(args.len() >= 3, "essai-vaapi <in.h264> <out.yuv> [device]");
    let device = args.get(3).map_or("/dev/dri/renderD128", |s| s.as_str());
    let data = std::fs::read(&args[1])?;

    let display = libva::Display::open_drm_display(device)
        .map_err(|e| anyhow::anyhow!("VA-API display on {device}: {e:?}"))?;
    eprintln!("VA-API: {}", display.query_vendor_string().unwrap_or_default());
    let gbm = GbmDevice::open(device).map_err(anyhow::Error::msg)?;
    eprintln!("GBM device open");

    let mut d: Decoder = StatelessDecoder::<H264, _>::new_vaapi(display, BlockingMode::Blocking)
        .map_err(|e| anyhow::anyhow!("decoder: {e:?}"))?;
    let mut out = Out { file: std::fs::File::create(&args[2])?, pictures: 0 };

    let (mut at, mut turns, mut allocated) = (0, 0u64, 0usize);
    while at < data.len() {
        turns += 1;
        anyhow::ensure!(turns < 100_000, "the decoder does not advance, at byte {at}");
        let info = d.stream_info().cloned();
        let gbm = &gbm;
        let allocated = &mut allocated;
        let mut alloc = || {
            let info = info.as_ref()?;
            let made = Arc::clone(gbm).new_frame(
                Fourcc::from(b"NV12"),
                info.display_resolution,
                info.coded_resolution,
                GbmUsage::Decode,
            );
            match made {
                Ok(frame) => {
                    *allocated += 1;
                    Some(frame)
                }
                Err(e) => {
                    eprintln!("GBM frame: {e}");
                    None
                }
            }
        };
        match d.decode(turns, &data[at..], &mut alloc) {
            Ok(n) => at += n.max(1),
            Err(DecodeError::CheckEvents | DecodeError::NotEnoughOutputBuffers(_)) => {
                events(&mut d, &mut out)?
            }
            Err(e) => anyhow::bail!("decode at byte {at}: {e:?}"),
        }
        events(&mut d, &mut out)?;
    }
    d.flush().map_err(|e| anyhow::anyhow!("flush: {e:?}"))?;
    events(&mut d, &mut out)?;
    eprintln!("{} pictures written, {} GBM frames allocated", out.pictures, allocated);
    Ok(())
}
