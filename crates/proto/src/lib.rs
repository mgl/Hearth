//! Wire protocol shared by the Hearth relay server and clients.
//!
//! The server is an *untrusted* relay: everything it routes is end-to-end
//! encrypted by the clients. The only things it learns are routing metadata
//! (which identity sends an opaque blob to which identities, and which
//! connections share a call room).
//!
//! Transport: QUIC (TLS 1.3). One bidirectional stream carries length-prefixed
//! postcard frames ([`ClientMsg`] / [`ServerMsg`]); call media travels as
//! unreliable QUIC datagrams ([`media`]).

pub mod frame;
pub mod media;

use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;

/// An identity is an Ed25519 public key. There are no accounts: a key pair
/// generated locally *is* the user.
pub type IdentityKey = [u8; 32];
/// Opaque, random call room identifier (unguessable, chosen by clients).
pub type RoomId = [u8; 16];

pub const PROTOCOL_VERSION: u16 = 1;
pub const ALPN: &[u8] = b"hearth/1";
/// Domain-separation label for the TLS exporter used as auth channel binding.
pub const AUTH_EXPORTER_LABEL: &[u8] = b"EXPORTER-hearth-auth-v1";
pub const AUTH_SIGN_CONTEXT: &[u8] = b"hearth-auth-v1";

/// Max size of a single control frame on the wire.
pub const MAX_FRAME: usize = 256 * 1024;
/// Max size of an end-to-end encrypted payload relayed by the server.
pub const MAX_PAYLOAD: usize = 128 * 1024;
/// Max number of recipients for one fan-out send.
pub const MAX_RECIPIENTS: usize = 256;
/// Max number of one-time prekeys stored per identity.
pub const MAX_ONE_TIME_PREKEYS: usize = 200;
/// Max participants in a call room.
pub const MAX_ROOM_SIZE: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedPrekey {
    pub id: u32,
    pub key: [u8; 32],
    #[serde(with = "BigArray")]
    pub sig: [u8; 64],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneTimePrekey {
    pub id: u32,
    pub key: [u8; 32],
}

/// Public key material needed to start an asynchronous X3DH session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrekeyBundle {
    pub identity: IdentityKey,
    /// X25519 identity key, signed by the Ed25519 identity.
    pub identity_x: [u8; 32],
    #[serde(with = "BigArray")]
    pub identity_x_sig: [u8; 64],
    pub signed_prekey: SignedPrekey,
    pub one_time: Option<OneTimePrekey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First frame. `sig` is an Ed25519 signature over
    /// `AUTH_SIGN_CONTEXT || tls_exporter(AUTH_EXPORTER_LABEL, 32)`, which binds
    /// the proof of key possession to this very TLS session (no replay, no relay).
    Hello {
        version: u16,
        identity: IdentityKey,
        #[serde(with = "BigArray")]
        sig: [u8; 64],
    },
    PublishBundle {
        identity_x: [u8; 32],
        #[serde(with = "BigArray")]
        identity_x_sig: [u8; 64],
        signed_prekey: SignedPrekey,
    },
    UploadOneTime { keys: Vec<OneTimePrekey> },
    FetchBundle { req: u32, identity: IdentityKey },
    /// Fan-out an opaque E2E payload. The server queues it for offline recipients.
    Send { req: u32, to: Vec<IdentityKey>, payload: Vec<u8> },
    /// Acknowledge (and delete from the server queue) delivered messages.
    Ack { ids: Vec<u64> },
    JoinRoom { room: RoomId },
    LeaveRoom,
    Ping { t: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    BadRequest,
    AuthFailed,
    VersionMismatch,
    RateLimited,
    TooLarge,
    QueueFull,
    RoomFull,
    NotInRoom,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome { one_time_remaining: u32, has_bundle: bool },
    Bundle { req: u32, bundle: Option<PrekeyBundle> },
    Deliver { id: u64, from: IdentityKey, ts: u64, payload: Vec<u8> },
    Sent { req: u32 },
    Error { req: u32, code: ErrorCode },
    OneTimeLow { remaining: u32 },
    /// Current members of the room this connection joined (server view, untrusted).
    RoomPeers { room: RoomId, peers: Vec<IdentityKey> },
    Pong { t: u64 },
    /// Another connection authenticated with the same identity.
    Replaced,
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame too large: {0} bytes")]
    TooLarge(usize),
    #[error("decode: {0}")]
    Decode(#[from] postcard::Error),
    #[error("malformed media packet")]
    BadMedia,
}

pub fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>, ProtoError> {
    Ok(postcard::to_allocvec(v)?)
}

pub fn decode<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Result<T, ProtoError> {
    Ok(postcard::from_bytes(b)?)
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
