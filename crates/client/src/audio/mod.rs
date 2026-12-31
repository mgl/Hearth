//! Real-time voice. The codec pipeline (libopus 1.6 with DRED/OSCE, jitter
//! buffer, mixer) is `hearth_voice`, the same code on every platform; this
//! module only connects it to the sound card:
//!
//! - desktop: cpal callbacks, an encoder thread and a mixer thread;
//! - phone: the same threads, with a microphone and a speaker that the app
//!   opens ([`lent`]);
//! - browser: an AudioWorklet for the sound card and a Web Worker running the
//!   wasm codec, so the page's thread only seals and sends.

use crate::text::{Text, text};
use hearth_proto::IdentityKey;

#[cfg(native_audio)]
mod native;
#[cfg(native_player)]
pub(crate) use native::output;
#[cfg(native_audio)]
pub use native::{AudioEngine, lent, list_devices};

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use web::{AudioEngine, on_page, wake};

/// In the browser, devices are listed by the page (the worker has no
/// `navigator.mediaDevices`), which answers the command before it gets here.
#[cfg(target_arch = "wasm32")]
pub fn list_devices(_events: async_channel::Sender<crate::api::Event>) {}

#[cfg(not(any(native_audio, target_arch = "wasm32")))]
mod disabled;
#[cfg(not(any(native_audio, target_arch = "wasm32")))]
pub use disabled::{AudioEngine, list_devices};

/// Why voice messages cannot be recorded or played here.
/// The chosen device is not there.
#[cfg_attr(not(any(sound_devices, target_arch = "wasm32")), allow(dead_code))]
pub(crate) fn missing(name: &str, input: bool) -> Text {
    match input {
        true => text!(
            "The microphone “%{name}” is not there: using the default one.",
            name = name
        ),
        false => text!(
            "The speakers “%{name}” are not there: using the default ones.",
            name = name
        ),
    }
}

#[cfg_attr(not(any(sound_devices, target_arch = "wasm32")), allow(dead_code))]
pub(crate) fn back(name: &str) -> Text {
    text!("“%{name}” is back: the call uses it again.", name = name)
}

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

#[cfg(test)]
mod tests {
    #[test]
    fn meters_scale_levels_and_end_with_the_microphone() {
        let (a, b) = ([1; 32], [2; 32]);
        assert_eq!(
            super::levels([(a, 0.1), (b, 0.5)].into_iter(), 0.2),
            [(Some(a), 0.4), (Some(b), 1.0), (None, 0.8)]
        );
    }
}
