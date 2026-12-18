//! Media datagram layout (all fields are authenticated as AEAD associated data):
//!
//! ```text
//! | ver u8 | epoch u32 BE | sender_tag [u8; 8] | counter u64 BE | ciphertext (opus || tag16) |
//! ```
//!
//! The relay forwards datagrams verbatim to the other room members.

use crate::ProtoError;

pub const MEDIA_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 1 + 4 + 8 + 8;
/// Conservative bound that fits inside a QUIC datagram on any sane path MTU.
pub const MAX_MEDIA_PACKET: usize = 1100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaHeader {
    pub epoch: u32,
    pub sender: [u8; 8],
    pub counter: u64,
}

impl MediaHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(MEDIA_VERSION);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.sender);
        out.extend_from_slice(&self.counter.to_be_bytes());
    }

    pub fn parse(pkt: &[u8]) -> Result<(MediaHeader, &[u8], &[u8]), ProtoError> {
        if pkt.len() < HEADER_LEN + 16 || pkt.len() > MAX_MEDIA_PACKET || pkt[0] != MEDIA_VERSION {
            return Err(ProtoError::BadMedia);
        }
        let epoch = u32::from_be_bytes(pkt[1..5].try_into().unwrap());
        let sender: [u8; 8] = pkt[5..13].try_into().unwrap();
        let counter = u64::from_be_bytes(pkt[13..21].try_into().unwrap());
        Ok((
            MediaHeader {
                epoch,
                sender,
                counter,
            },
            &pkt[..HEADER_LEN],
            &pkt[HEADER_LEN..],
        ))
    }
}

/// Short, stable tag for an identity used in media headers.
pub fn sender_tag(identity: &[u8; 32]) -> [u8; 8] {
    identity[..8].try_into().unwrap()
}
