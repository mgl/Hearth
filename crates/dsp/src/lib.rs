//! Microphone processing for the desktop client, 48 kHz mono, 10 ms frames:
//!
//! ```text
//! mic -> high-pass + AEC3 (echo) -> DeepFilterNet3 (noise) -> AGC2 (level, limiter) -> Opus
//!              ^
//!              far end: exactly what the mixer sends to the speakers
//! ```
//!
//! - Echo: WebRTC's AEC3, the echo canceller Chromium ships, through sonora
//!   (a pure Rust port checked against the C++ reference suite). It runs at
//!   48 kHz internally (sonora defaults to 32 kHz, which would cut the top
//!   band) and is fed the decoded mix itself, so no loopback capture or
//!   operating-system processing is involved.
//! - Noise: DeepFilterNet3, a neural full-band speech enhancer, in its
//!   no-look-ahead variant (10 ms of delay). It replaces WebRTC's statistical
//!   suppressor and also removes non-stationary noise (keyboard, dishes,
//!   traffic) that the latter lets through.
//! - Level: WebRTC's AGC2 (adaptive digital gain with an RNN voice detector,
//!   and a limiter), after denoising so it never amplifies noise.
//!
//! The same chain could run in the browser (both libraries compile to
//! wasm); there, Chromium's own processing is used for now.

mod dfn;

pub use dfn::{DELAY as DENOISE_DELAY, Denoiser, preload};

use anyhow::Result;
use sonora::config::{
    AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter, MaxProcessingRate, Pipeline,
};
use sonora::{AudioProcessing, Config, StreamConfig};

/// Samples per frame (10 ms at 48 kHz).
pub const FRAME: usize = dfn::HOP_SIZE;
pub const RATE: u32 = 48_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub auto_gain: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            auto_gain: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    /// Echo return loss enhancement, dB (how much echo AEC3 removes).
    pub erle_db: Option<f64>,
    /// Echo path delay estimated by AEC3, ms.
    pub echo_delay_ms: Option<i32>,
    /// Speech-to-noise ratio estimated by the denoiser on the last frame, dB.
    pub snr_db: Option<f32>,
}

pub struct CaptureProcessor {
    settings: Settings,
    aec: AudioProcessing,
    denoiser: Option<Denoiser>,
    agc: AudioProcessing,
    out: [f32; FRAME],
}

fn stream() -> StreamConfig {
    StreamConfig::new(RATE, 1)
}

fn pipeline() -> Pipeline {
    Pipeline {
        maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
        ..Default::default()
    }
}

impl CaptureProcessor {
    /// Builds the chain. If the neural denoiser cannot be loaded, it falls back
    /// to no noise suppression and says so in the log; echo cancellation and
    /// gain control do not depend on it.
    pub fn new(settings: Settings) -> Self {
        let aec = AudioProcessing::builder()
            .config(Config {
                pipeline: pipeline(),
                high_pass_filter: Some(HighPassFilter::default()),
                echo_canceller: settings.echo_cancellation.then(EchoCanceller::default),
                ..Default::default()
            })
            .capture_config(stream())
            .render_config(stream())
            .build();
        let agc = AudioProcessing::builder()
            .config(Config {
                pipeline: pipeline(),
                gain_controller2: settings.auto_gain.then(|| GainController2 {
                    adaptive_digital: Some(AdaptiveDigital::default()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .capture_config(stream())
            .render_config(stream())
            .build();
        let denoiser = if settings.noise_suppression {
            match Denoiser::new() {
                Ok(d) => Some(d),
                Err(e) => {
                    tracing::warn!("noise suppression unavailable: {e:#}");
                    None
                }
            }
        } else {
            None
        };
        Self {
            settings,
            aec,
            denoiser,
            agc,
            out: [0.; FRAME],
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Feeds 10 ms of what is about to be played. Call it as the far end is
    /// produced, before the matching echo reaches [`Self::capture`]; AEC3
    /// finds the actual delay itself (up to about half a second).
    pub fn render(&mut self, far: &[f32; FRAME]) {
        if !self.settings.echo_cancellation {
            return;
        }
        let _ = self.aec.process_render_f32(&[far], &mut [&mut self.out]);
    }

    /// Hint for the delay between [`Self::render`] and the echo appearing in
    /// [`Self::capture`] (output queue plus device latency).
    pub fn set_delay_ms(&mut self, ms: i32) {
        let _ = self.aec.set_stream_delay_ms(ms);
    }

    /// Processes 10 ms of microphone signal in place. With `transmit` false
    /// (muted), echo cancellation keeps adapting but the denoiser is skipped.
    pub fn capture(&mut self, frame: &mut [f32; FRAME], transmit: bool) -> Result<()> {
        self.aec
            .process_capture_f32(&[&frame[..]], &mut [&mut self.out])
            .map_err(|e| anyhow::anyhow!("echo canceller: {e:?}"))?;
        frame.copy_from_slice(&self.out);
        if !transmit {
            return Ok(());
        }
        if let Some(d) = self.denoiser.as_mut() {
            d.process(frame)?;
        }
        if self.settings.auto_gain {
            self.agc
                .process_capture_f32(&[&frame[..]], &mut [&mut self.out])
                .map_err(|e| anyhow::anyhow!("gain control: {e:?}"))?;
            frame.copy_from_slice(&self.out);
        }
        Ok(())
    }

    pub fn stats(&self) -> Stats {
        let s = self.aec.statistics();
        Stats {
            erle_db: s.echo_return_loss_enhancement,
            echo_delay_ms: s.delay_ms,
            snr_db: self.denoiser.as_ref().map(|d| d.lsnr),
        }
    }
}
