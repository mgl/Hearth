//! Media datagram layout (the header is authenticated as AEAD associated data):
//!
//! ```text
//! | kind u8 | epoch u32 BE | sender_tag [u8; 8] | counter u64 BE | ciphertext (frame || tag16) | proofs [u8; 4] x n |
//! ```
//!
//! Every member has the key that opens the ciphertext, so that key does not
//! tell which member made it: the proofs do, one for each of the `n` others,
//! that only the sender and that one can make. There is none in a call of two.
//!
//! The kind is all the relay reads: it lets video wait, or go, before voice.
//!
//! The relay forwards datagrams to the other room members verbatim, behind a
//! 4-byte timestamp of its own (ms on its clock, wrapping): the receiver
//! measures the one-way delay variation of its downlink with it, which
//! round-trip times cannot separate from the uplink's.

use crate::ProtoError;

/// What a packet carries, its first byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    /// Opus.
    Voice = 1,
    /// A piece of a video frame: the first to go on a congested path.
    Video = 2,
    /// What the members tell each other about their videos: little, and as
    /// urgent as voice.
    Control = 3,
    /// Opus too: the sound of a shared screen.
    Sound = 4,
}

impl MediaKind {
    /// The kind of `pkt`; `None` when it is no media packet.
    pub fn of(pkt: &[u8]) -> Option<Self> {
        match pkt.first()? {
            1 => Some(Self::Voice),
            2 => Some(Self::Video),
            3 => Some(Self::Control),
            4 => Some(Self::Sound),
            _ => None,
        }
    }
}

pub const HEADER_LEN: usize = 1 + 4 + 8 + 8;
/// Conservative bound that fits inside a QUIC datagram on any sane path MTU.
pub const MAX_MEDIA_PACKET: usize = 1100;
/// A proof of who sent the packet, for one of the other members.
pub const PROOF_LEN: usize = 4;
/// Most proofs in a packet: one for each other member of a full room.
pub const MAX_PROOFS: usize = crate::MAX_ROOM_SIZE - 1;
/// Largest frame that fits a packet, whatever the size of the call.
pub const MAX_FRAME: usize = MAX_MEDIA_PACKET - HEADER_LEN - 16 - MAX_PROOFS * PROOF_LEN;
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
    pub kind: MediaKind,
    pub epoch: u32,
    pub sender: [u8; 8],
    pub counter: u64,
}

impl MediaHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(self.kind as u8);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.sender);
        out.extend_from_slice(&self.counter.to_be_bytes());
    }

    /// The header, its bytes, and all that follows it.
    pub fn parse(pkt: &[u8]) -> Result<(MediaHeader, &[u8], &[u8]), ProtoError> {
        if pkt.len() < HEADER_LEN + 16 || pkt.len() > MAX_MEDIA_PACKET {
            return Err(ProtoError::BadMedia);
        }
        let kind = MediaKind::of(pkt).ok_or(ProtoError::BadMedia)?;
        let epoch = u32::from_be_bytes(pkt[1..5].try_into().unwrap());
        let sender: [u8; 8] = pkt[5..13].try_into().unwrap();
        let counter = u64::from_be_bytes(pkt[13..21].try_into().unwrap());
        Ok((
            MediaHeader {
                kind,
                epoch,
                sender,
                counter,
            },
            &pkt[..HEADER_LEN],
            &pkt[HEADER_LEN..],
        ))
    }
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

    #[test]
    fn a_frame_fits_with_all_its_proofs() {
        let proofs = MAX_PROOFS * PROOF_LEN;
        assert_eq!(MAX_FRAME + HEADER_LEN + 16 + proofs, MAX_MEDIA_PACKET);
    }

    fn packet(len: usize) -> Vec<u8> {
        let mut p = Vec::new();
        MediaHeader {
            kind: MediaKind::Voice,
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
        for (byte, kind) in [
            (0, None),
            (1, Some(MediaKind::Voice)),
            (2, Some(MediaKind::Video)),
            (3, Some(MediaKind::Control)),
            (4, Some(MediaKind::Sound)),
            (5, None),
        ] {
            let mut p = packet(100);
            p[0] = byte;
            assert_eq!(MediaHeader::parse(&p).ok().map(|(h, ..)| h.kind), kind);
        }
        assert_eq!(MediaKind::of(&[]), None);
    }
}
