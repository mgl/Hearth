//! Persistent client state, encrypted at rest with AES-256-GCM.
//!
//! The key comes from a passphrase (Argon2id, 64 MiB, t=3) or, by default, from
//! a random key stored apart from the state (protects against leaks of the state
//! file alone, e.g. through backups or sync tools). An exclusive lock prevents
//! two instances from using the same identity concurrently (which would fork the
//! ratchets).
//!
//! The messages of each conversation are saved apart ([`history`]), so that a
//! save writes only what changed.
//!
//! Desktop: files in the data directory, crash-safe writes (temp file + fsync +
//! atomic rename), OS file lock. Browser: IndexedDB (one transaction per
//! save), Web Locks API against a second tab.

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod cut;
#[cfg(not(target_arch = "wasm32"))]
mod disk;
mod history;
mod seal;
mod state;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use anyhow::Result;

pub use seal::{Locked, Sealer};
pub use state::*;

#[cfg(target_arch = "wasm32")]
pub use browser::Storage;
#[cfg(not(target_arch = "wasm32"))]
pub use disk::Storage;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use disk::{in_use, replace as write_over, write_private};

/// Outcome of [`Storage::persist`].
pub enum Persist {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Done(Result<()>),
    /// Asynchronous write; completion arrives as `Internal::Saved`.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    Pending,
}
