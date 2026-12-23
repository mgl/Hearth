//! Video of calls, camera and screen.
//!
//! - [`packet`]: the plaintext of video packets, and what the members of a
//!   call tell each other about their videos;
//! - [`receive`]: frames put back together from the packets, and what to ask
//!   for again;
//! - [`picture`]: pixels, their conversions and sizes;
//! - [`ladder`]: the size and rate a video is encoded at, from its bit rate;
//! - `codec`: AV1.

#[cfg(all(feature = "codec", not(target_arch = "wasm32")))]
pub mod codec;
pub mod ladder;
pub mod packet;
pub mod picture;
pub mod receive;

pub use packet::Source;
