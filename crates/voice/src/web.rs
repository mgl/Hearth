//! The browser's voice worker: a Web Worker (`web/voice-worker.js`) drives
//! this module between the AudioWorklet (sound card, 20 ms frames) and the
//! page (network and media encryption). Nothing here touches the main thread,
//! so the codec and its neural networks never delay the interface.

use crate::note::{self, NoteEncoder, Player};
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
    /// Loss on our path, as measured by the client.
    path_loss: u32,
    /// The voice message being recorded, and the one being played.
    recorder: Option<NoteEncoder>,
    player: Option<Player>,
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
            path_loss: 0,
            recorder: None,
            player: None,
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
        if let Some(r) = &mut self.recorder {
            r.push(pcm).map_err(js_err)?;
        }
        let loss = self.mixer.loss_pct().max(self.path_loss);
        self.enc
            .process(pcm, send, loss)
            .map(|p| p.map(|(p, _)| p.to_vec()))
            .map_err(js_err)
    }

    /// Record what `capture` gets into a voice message.
    pub fn record(&mut self) -> Result<(), JsError> {
        self.recorder = Some(NoteEncoder::new().map_err(js_err)?);
        Ok(())
    }

    /// The voice message recorded (Ogg Opus), if one was.
    pub fn finish(&mut self) -> Result<Option<Vec<u8>>, JsError> {
        self.recorder
            .take()
            .map(|r| r.finish().map_err(js_err))
            .transpose()
    }

    /// Length of the recording so far (ms), and whether it is full.
    pub fn recorded_ms(&self) -> u32 {
        self.recorder.as_ref().map_or(0, |r| r.duration_ms())
    }

    pub fn recording_full(&self) -> bool {
        self.recorder.as_ref().is_some_and(|r| r.is_full())
    }

    /// Play a voice message over what `mix` returns.
    pub fn play(&mut self, file: &[u8]) -> Result<(), JsError> {
        self.player = None;
        let pcm = note::decode(file).map_err(|e| JsError::new(&e.to_string()))?;
        self.player = Some(Player::new(pcm));
        Ok(())
    }

    pub fn stop_playing(&mut self) {
        self.player = None;
    }

    /// Where playback is (ms); its length is `played_total`, 0 once it ended.
    pub fn played_ms(&self) -> u32 {
        self.player.as_ref().map_or(0, |p| p.position_ms())
    }

    pub fn played_total(&self) -> u32 {
        self.player
            .as_ref()
            .filter(|p| !p.done())
            .map_or(0, |p| p.duration_ms())
    }

    /// 20 ms frames in the packets `capture` returns.
    pub fn packet_frames(&self) -> u32 {
        self.enc.packet_frames() as u32
    }

    /// Encoder settings from the client's rate adaptation: Opus bitrate
    /// (b/s), 20 ms frames per packet, loss expected on the path (%).
    pub fn tune(&mut self, bitrate: u32, frames: u32, loss_pct: u32) {
        self.enc.set_bitrate(bitrate);
        self.enc.set_packet_frames(frames as usize);
        self.path_loss = loss_pct;
    }

    /// How much louder or quieter to play talkers (32 bytes each in `ids`).
    pub fn set_gains(&mut self, ids: &[u8], gains: &[f32]) {
        let ids = ids.as_chunks::<32>().0.iter();
        self.mixer.gains = ids.copied().zip(gains.iter().copied()).collect();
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
        if let Some(p) = &mut self.player {
            p.mix_into(&mut self.out);
        }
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
