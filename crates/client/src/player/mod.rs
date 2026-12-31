//! Plays the videos and the sounds of messages. On desktop, this reads the
//! common formats; in a browser, it plays them itself.

#[cfg(native_player)]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(native_player)]
pub use native::{Player, prepare};
#[cfg(target_arch = "wasm32")]
pub use web::{Player, prepare};

/// Why a file is not played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unplayable {
    /// Coded in a way that is not read here: its name, or "?".
    Codec(String),
    /// Too large to be decoded in time.
    Large(u32, u32),
    /// For the log.
    Broken(String),
}

/// What a file has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Info {
    /// 0 if it does not say.
    pub duration_ms: u64,
    /// Of its pictures, as they show; `None` for a sound.
    pub size: Option<(u32, u32)>,
    pub sound: bool,
}

/// Where a player is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct At {
    pub ms: u64,
    pub playing: bool,
    /// It got to the end: to play again starts it over.
    pub over: bool,
}
