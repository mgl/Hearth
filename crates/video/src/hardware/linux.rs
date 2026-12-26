//! NVENC and VA-API. Their libraries come with the driver and are looked for
//! when needed: Hearth starts without them.

use super::{Backend, Encoder, Open};
use crate::codec::Config;
use crate::picture::I420;
use hwcodec::{
    Codec, EncoderConfig, HardwareEncoder, I420Frame, VideoEncoder, open_hardware_encoder,
};
use std::sync::Arc;

struct Driver {
    encoder: Box<dyn VideoEncoder>,
    /// Pictures given, which are the clock of the driver.
    given: i64,
}

fn text(e: hwcodec::Error) -> String {
    e.to_string()
}

pub fn encoders() -> Vec<(String, Open)> {
    [HardwareEncoder::Nvenc, HardwareEncoder::Vaapi]
        .into_iter()
        .map(|which| {
            let open = move |c: Config| {
                let mut config = EncoderConfig::new(c.width, c.height, c.fps, c.bps / 1000);
                // the relay drops no frame by itself
                config.temporal_layers = Some(1);
                let encoder = open_hardware_encoder(which, Codec::Av1, config).map_err(text)?;
                Ok(Encoder::new(Driver { encoder, given: 0 }, c))
            };
            (which.to_string(), Arc::new(open) as Open)
        })
        .collect()
}

impl Backend for Driver {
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

pub fn decoders() -> Vec<(String, super::OpenDecoder)> {
    Vec::new()
}
