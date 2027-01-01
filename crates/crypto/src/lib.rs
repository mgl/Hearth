//! End-to-end cryptography for Hearth.
//!
//! Native builds take every primitive from `aws-lc-rs` (AWS-LC / BoringSSL
//! lineage): AES-256-GCM uses AES-NI/VAES + CLMUL (or ARMv8 crypto extensions),
//! SHA-256 uses SHA-NI, X25519/Ed25519 use the formally verified (fiat-crypto)
//! assembly paths. The browser build uses RustCrypto and dalek instead, with
//! identical outputs (see `backend`). ML-KEM-768 is RustCrypto's on both
//! (see `prims::KemSecret`), and the points that IDs are come from
//! curve25519-dalek on both (see `curve`).
//!
//! No secret and no proof of who speaks rests on elliptic curves alone, which
//! a quantum computer would break: each such exchange or signature is also
//! made with ML-KEM or ML-DSA, and holds as long as one of the two does.
//!
//! * Identities (`identity`): Ed25519 and ML-DSA-44 signatures together. An ID
//!   is a point of the curve of Ed25519 that stands for both keys as a hash
//!   would.
//! * 1:1 sessions: PQXDH (signed and one-time prekeys, with ML-KEM-768 in the
//!   signed one; `x3dh`) followed by the Double Ratchet, which takes a new
//!   ML-KEM secret every few turns (`ratchet`).
//! * Groups: Sender Keys (symmetric hash ratchet per member, with a MAC for
//!   each reader), distributed over the pairwise Double Ratchet sessions.
//! * Everything the relay carries is sealed again (`seal`), hiding the sender
//!   and the session and group headers from the relay.
//! * Several devices: each has its own keys, and the identity signs the list of
//!   them (`devices`). A code typed on a new device adds it (`link`).
//! * Uploads: the relay grants an identity tokens it cannot recognise when they
//!   are spent, over a connection without identity (`token`).
//! * Releases of the desktop app are signed as identities sign (`release`).
//! * Calls: each participant has its own media key per epoch (rotated on every
//!   membership change), distributed E2E; frames are sealed with AES-256-GCM.

mod backend;
mod curve;
pub mod devices;
pub mod file;
pub mod identity;
pub mod link;
pub mod media;
pub mod prims;
pub mod ratchet;
pub mod release;
mod replay;
pub mod safety;
pub mod seal;
pub mod sender_key;
pub mod session;
mod taken;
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
