//! Video of calls, camera and screen.
//!
//! - [`packet`]: the plaintext of video packets, and what the members of a
//!   call tell each other about their videos;
//! - [`receive`]: frames put back together from the packets, and what to ask
//!   for again;
//! - [`picture`]: pixels, their conversions and sizes;
//! - [`ladder`]: the size and rate a video is encoded at, from its bit rate;
//! - [`timing`]: when a video needs its next frame;
//! - `codec`: AV1;
//! - `hardware`: AV1 made by the graphics card;
//! - `capture`: cameras and screens.

#[cfg(all(feature = "capture", not(target_arch = "wasm32")))]
pub mod capture;
#[cfg(all(feature = "codec", not(target_arch = "wasm32")))]
pub mod codec;
#[cfg(all(feature = "hardware", not(target_arch = "wasm32")))]
pub mod hardware;
pub mod ladder;
pub mod packet;
pub mod picture;
pub mod receive;
pub mod timing;

pub use packet::Source;
