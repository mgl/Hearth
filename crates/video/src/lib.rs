//! Video of calls, camera and screen.
//!
//! - [`packet`]: the plaintext of video packets, and what the members of a
//!   call tell each other about their videos;
//! - [`receive`]: frames put back together from the packets, and what to ask
//!   for again;
//! - [`picture`]: pixels, their conversions and sizes;
//! - [`ladder`]: the size and rate a video is encoded at, from its bit rate;
//! - [`timing`]: when a video needs its next frame;
//! - [`codecs`]: which codec a video takes;
//! - `codec`: AV1 on the processor;
//! - `hardware`: the codecs of the graphics card;
//! - `capture`: cameras and screens.

#[cfg(all(feature = "capture", not(target_arch = "wasm32")))]
pub mod capture;
#[cfg(all(feature = "codec", not(target_arch = "wasm32")))]
pub mod codec;
pub mod codecs;
#[cfg(all(windows, any(feature = "capture", feature = "hardware")))]
mod foundation;
#[cfg(all(feature = "hardware", not(target_arch = "wasm32")))]
pub mod hardware;
pub mod ladder;
pub mod packet;
pub mod picture;
pub mod receive;
pub mod timing;

pub use codecs::{Codec, Codecs};
pub use packet::Source;
