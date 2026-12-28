//! Hearth voice pipeline, shared by the desktop client (audio threads) and the
//! browser (a Web Worker): libopus 1.6 with DRED and OSCE, the encoder
//! settings, and the per-talker jitter buffer and mixer.

pub mod codec;
mod ffi;
pub mod note;
pub mod pipeline;
#[cfg(target_arch = "wasm32")]
mod wasm_libc;
#[cfg(target_arch = "wasm32")]
mod web;

/// Opus `OPUS_SET_*` requests used by Hearth.
pub mod ctl {
    pub const BITRATE: i32 = 4002;
    pub const VBR: i32 = 4006;
    pub const COMPLEXITY: i32 = 4010;
    pub const INBAND_FEC: i32 = 4012;
    pub const PACKET_LOSS_PERC: i32 = 4014;
    pub const DTX: i32 = 4016;
    pub const SIGNAL: i32 = 4024;
    pub const DRED_DURATION: i32 = 4050;
    pub const OSCE_BWE: i32 = 4054;
    pub const SIGNAL_VOICE: i32 = 3001;
    pub const SIGNAL_MUSIC: i32 = 3002;
}

pub const RATE: u32 = 48_000;
/// 20 ms frames: best quality/overhead trade-off for Opus VoIP.
pub const FRAME: usize = 960;
