//! Encoder settings and the receive side (per-talker jitter buffer, loss
//! recovery, mixer, limiter), independent of how audio reaches the device:
//! audio threads on desktop, a Web Worker in the browser.

mod encoder;
mod mixer;
mod sound;
mod stream;
#[cfg(test)]
mod tests;
mod versions;

pub use encoder::VoiceEncoder;
pub use mixer::{Mixer, Recovered, desktop_complexity};
pub use sound::SoundEncoder;
pub use versions::{Packet, Tune, VoiceVersions};

/// Largest Opus payload that still fits a sealed media datagram.
pub const MAX_OPUS_BYTES: usize = hearth_proto::media::MAX_FRAME;

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Makes `pcm` `gain` times as loud, and no louder than a sample can be.
pub fn amplify(pcm: &mut [f32], gain: f32) {
    if gain != 1.0 {
        pcm.iter_mut()
            .for_each(|v| *v = (*v * gain).clamp(-1.0, 1.0));
    }
}

/// Encoder bitrate range and longest packet (60 ms), shared with the rate
/// control. Each datagram carries about 95 bytes of headers (media header and
/// tag, QUIC, UDP/IP): 38 kb/s at one packet per 20 ms, 13 kb/s at one per
/// 60 ms, which is what lets a call fit a 32 kb/s link.
pub use hearth_proto::rate::{MAX_BITRATE, MAX_PACKET_FRAMES, MIN_BITRATE};
