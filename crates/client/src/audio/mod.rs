//! Real-time voice. The codec pipeline (libopus 1.6 with DRED/OSCE, jitter
//! buffer, mixer) is `hearth_voice`, the same code on every platform; this
//! module only connects it to the sound card:
//!
//! - desktop: cpal callbacks, an encoder thread and a mixer thread;
//! - browser: an AudioWorklet for the sound card and a Web Worker running the
//!   wasm codec, so the page's thread only seals and sends.

use hearth_proto::IdentityKey;

#[cfg(native_audio)]
mod native;
#[cfg(native_audio)]
pub use native::AudioEngine;

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use web::{AudioEngine, on_page, wake};

#[cfg(not(any(native_audio, target_arch = "wasm32")))]
mod disabled {
    use crate::api::Event;
    use crate::engine::Internal;
    use crate::media::MediaShared;
    use anyhow::{Result, anyhow};
    use std::sync::Arc;
    use tokio::sync::mpsc;

    pub struct AudioEngine;

    impl AudioEngine {
        pub fn start(
            _media: Arc<MediaShared>,
            _events: async_channel::Sender<Event>,
            _internal: mpsc::UnboundedSender<Internal>,
        ) -> Result<Self> {
            Err(anyhow!("audio support not compiled in"))
        }
    }
}
#[cfg(not(any(native_audio, target_arch = "wasm32")))]
pub use disabled::AudioEngine;

/// UI meter values (0..1) from smoothed RMS levels: every talker, then the
/// microphone (`None`).
#[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
pub(crate) fn levels(
    talkers: impl Iterator<Item = (IdentityKey, f32)>,
    mic: f32,
) -> Vec<(Option<IdentityKey>, f32)> {
    let meter = |l: f32| (l * 4.0).min(1.0);
    let mut v: Vec<_> = talkers.map(|(k, l)| (Some(k), meter(l))).collect();
    v.push((None, meter(mic)));
    v
}
