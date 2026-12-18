//! The browser's voice worker: a Web Worker (`web/voice-worker.js`) drives
//! this module between the AudioWorklet (sound card, 20 ms frames) and the
//! page (network and media encryption). Nothing here touches the main thread,
//! so the codec and its neural networks never delay the interface.

use crate::pipeline::{Mixer, VoiceEncoder};
use crate::{FRAME, codec};
use wasm_bindgen::prelude::*;

/// Decoder complexity in the browser: the codec runs as wasm (SIMD, no
/// AVX/NEON kernels), so NoLACE is kept for 1:1 and small calls only.
fn web_complexity(streams: usize) -> i32 {
    match streams {
        0..=2 => 7,
        3..=8 => 6,
        _ => 5,
    }
}

#[wasm_bindgen]
pub struct Voice {
    enc: VoiceEncoder,
    mixer: Mixer<[u8; 32]>,
    out: [f32; FRAME],
}

fn js_err(e: codec::Error) -> JsError {
    JsError::new(&format!("opus: {e}"))
}

#[wasm_bindgen]
impl Voice {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<Voice, JsError> {
        std::panic::set_hook(Box::new(|info| {
            web_sys_console_error(&info.to_string());
        }));
        let (enc, refused) = VoiceEncoder::new().map_err(js_err)?;
        for (req, e) in refused {
            web_sys_console_error(&format!("opus encoder ctl {req}: {e}"));
        }
        Ok(Voice {
            enc,
            mixer: Mixer::new(web_complexity).map_err(js_err)?,
            out: [0.0; FRAME],
        })
    }

    /// libopus version string.
    pub fn version() -> String {
        codec::version()
    }

    /// One captured 20 ms frame (960 samples, mono 48 kHz). Returns the Opus
    /// packet to send, if any (`send` false when muted or not in a call).
    pub fn capture(&mut self, pcm: &[f32], send: bool) -> Result<Option<Vec<u8>>, JsError> {
        let Ok(pcm) = <&[f32; FRAME]>::try_from(pcm) else {
            return Err(JsError::new("capture frame must be 960 samples"));
        };
        let loss = self.mixer.loss_pct();
        self.enc
            .process(pcm, send, loss)
            .map(|p| p.map(<[u8]>::to_vec))
            .map_err(js_err)
    }

    /// A decrypted frame from a talker (32-byte identity).
    pub fn push(&mut self, sender: &[u8], counter: u64, payload: Vec<u8>) {
        if let Ok(k) = <[u8; 32]>::try_from(sender) {
            self.mixer.push(k, counter, payload);
        }
    }

    /// The next 20 ms to play.
    pub fn mix(&mut self, deaf: bool) -> Vec<f32> {
        self.mixer.mix(&mut self.out, deaf);
        self.out.to_vec()
    }

    /// Microphone level (smoothed RMS).
    pub fn mic_level(&self) -> f32 {
        self.enc.level()
    }

    /// Talker identities, 32 bytes each, in the order of `talker_levels`.
    pub fn talker_keys(&self) -> Vec<u8> {
        self.mixer.levels().flat_map(|(k, _)| k).collect()
    }

    pub fn talker_levels(&self) -> Vec<f32> {
        self.mixer.levels().map(|(_, l)| l).collect()
    }

    /// [frames rebuilt by FEC, by DRED, concealed, current loss %, packets
    /// too late, silent frames skipped].
    pub fn stats(&self) -> Vec<f64> {
        let r = self.mixer.recovered;
        vec![
            r.fec as f64,
            r.dred as f64,
            r.concealed as f64,
            self.mixer.loss_pct() as f64,
            r.late as f64,
            r.skipped as f64,
        ]
    }
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn web_sys_console_error(s: &str);
}
