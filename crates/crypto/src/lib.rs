//! End-to-end cryptography for Hearth.
//!
//! Native builds take every primitive from `aws-lc-rs` (AWS-LC / BoringSSL
//! lineage): AES-256-GCM uses AES-NI/VAES + CLMUL (or ARMv8 crypto extensions),
//! SHA-256 uses SHA-NI, X25519/Ed25519 use the formally verified (fiat-crypto)
//! assembly paths. The browser build uses RustCrypto and dalek instead, with
//! identical outputs (see `backend`). ML-KEM-768 is RustCrypto's on both
//! (see `prims::KemSecret`).
//!
//! * 1:1 sessions: PQXDH (X3DH with signed + one-time prekeys, plus ML-KEM-768
//!   in the signed prekey) followed by the Double Ratchet.
//! * Groups: Sender Keys (symmetric hash ratchet per member, signed by Ed25519),
//!   distributed over the pairwise Double Ratchet sessions.
//! * Everything the relay carries is sealed again (`seal`), hiding the sender
//!   and the session and group headers from the relay.
//! * Several devices: each has its own keys, and the identity signs the list of
//!   them (`devices`). A code typed on a new device adds it (`link`).
//! * Uploads: the relay grants an identity tokens it cannot recognise when they
//!   are spent, over a connection without identity (`token`).
//! * Calls: each participant has its own media key per epoch (rotated on every
//!   membership change), distributed E2E; frames are sealed with AES-256-GCM.

mod backend;
pub mod devices;
pub mod file;
pub mod identity;
pub mod link;
pub mod media;
pub mod prims;
pub mod ratchet;
mod replay;
pub mod safety;
pub mod seal;
pub mod sender_key;
pub mod session;
pub mod token;
pub mod x3dh;

pub use identity::{Identity, IdentityKey, identity_to_string, parse_identity};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("invalid signature")]
    BadSignature,
    #[error("invalid key")]
    BadKey,
    #[error("decryption failed")]
    Decrypt,
    #[error("unknown prekey")]
    UnknownPrekey,
    #[error("too many skipped messages")]
    TooManySkipped,
    #[error("no session")]
    NoSession,
    #[error("duplicate or replayed message")]
    Duplicate,
    #[error("malformed message")]
    Malformed,
    #[error("internal crypto failure")]
    Internal,
}

pub type Result<T> = std::result::Result<T, CryptoError>;
