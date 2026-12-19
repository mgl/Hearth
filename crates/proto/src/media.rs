//! Media datagram layout (all fields are authenticated as AEAD associated data):
//!
//! ```text
//! | ver u8 | epoch u32 BE | sender_tag [u8; 8] | counter u64 BE | ciphertext (opus || tag16) |
//! ```
//!
//! The relay forwards datagrams to the other room members verbatim, behind a
//! 4-byte timestamp of its own (ms on its clock, wrapping): the receiver
//! measures the one-way delay variation of its downlink with it, which
//! round-trip times cannot separate from the uplink's.

use crate::ProtoError;

pub const MEDIA_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 1 + 4 + 8 + 8;
/// Conservative bound that fits inside a QUIC datagram on any sane path MTU.
pub const MAX_MEDIA_PACKET: usize = 1100;
/// The relay's timestamp in front of forwarded datagrams.
pub const STAMP_LEN: usize = 4;

/// A media datagram as the relay forwards it: `relay_ms` then `pkt`.
pub fn stamp(relay_ms: u32, pkt: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(STAMP_LEN + pkt.len());
    out.extend_from_slice(&relay_ms.to_be_bytes());
    out.extend_from_slice(pkt);
    out
}

/// Split a forwarded datagram into the relay's timestamp and the packet.
pub fn unstamp(d: &[u8]) -> Option<(u32, &[u8])> {
    let (ts, pkt) = d.split_first_chunk::<STAMP_LEN>()?;
    Some((u32::from_be_bytes(*ts), pkt))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_round_trip() {
        let d = stamp(0xDEAD_BEEF, b"media");
        assert_eq!(unstamp(&d), Some((0xDEAD_BEEF, &b"media"[..])));
        assert_eq!(unstamp(b"abc"), None);
    }

    fn packet(len: usize) -> Vec<u8> {
        let mut p = Vec::new();
        MediaHeader {
            epoch: 7,
            sender: [9; 8],
            counter: 1 << 40,
        }
        .write(&mut p);
        p.resize(len, 0xAB);
        p
    }

    #[test]
    fn parse_accepts_exactly_the_valid_lengths() {
        // shortest: a header and an empty ciphertext's 16-byte tag
        let p = packet(HEADER_LEN + 16);
        let (h, aad, body) = MediaHeader::parse(&p).unwrap();
        assert_eq!((h.epoch, h.sender, h.counter), (7, [9; 8], 1 << 40));
        assert_eq!((aad.len(), body.len()), (HEADER_LEN, 16));
        assert!(MediaHeader::parse(&packet(HEADER_LEN + 15)).is_err());
        assert!(MediaHeader::parse(&packet(MAX_MEDIA_PACKET)).is_ok());
        assert!(MediaHeader::parse(&packet(MAX_MEDIA_PACKET + 1)).is_err());
        let mut other_version = packet(100);
        other_version[0] = MEDIA_VERSION + 1;
        assert!(MediaHeader::parse(&other_version).is_err());
    }
}
