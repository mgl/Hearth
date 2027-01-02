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
//! The kind is all the relay reads. Its low four bits are a [`MediaKind`], which
//! lets video wait, or go, before voice; the others, a [`Version`], which lets
//! each member get what their connection has room for.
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
        read_kind(*pkt.first()?).map(|(kind, _)| kind)
    }
}

/// Which version of a voice, a video or a sound a packet is of. Who sends to
/// members that receive at very different rates makes two, and the relay gives
/// each member one of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Version {
    /// There is no other: for everyone.
    #[default]
    Only = 0,
    /// For those who have room for it.
    Full = 1,
    /// For the others.
    Light = 2,
}

impl Version {
    /// That of `pkt`; `None` when it is no media packet.
    pub fn of(pkt: &[u8]) -> Option<Self> {
        read_kind(*pkt.first()?).map(|(_, version)| version)
    }

    pub fn is_light(self) -> bool {
        self == Self::Light
    }
}

/// The first byte of a packet.
pub fn kind_byte(kind: MediaKind, version: Version) -> u8 {
    kind as u8 | (version as u8) << 4
}

fn read_kind(byte: u8) -> Option<(MediaKind, Version)> {
    let kind = match byte & 0xF {
        1 => MediaKind::Voice,
        2 => MediaKind::Video,
        3 => MediaKind::Control,
        4 => MediaKind::Sound,
        _ => return None,
    };
    let version = match byte >> 4 {
        0 => Version::Only,
        // what members tell each other is for all of them
        1 if kind != MediaKind::Control => Version::Full,
        2 if kind != MediaKind::Control => Version::Light,
        _ => return None,
    };
    Some((kind, version))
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
    pub version: Version,
    pub epoch: u32,
    pub sender: [u8; 8],
    pub counter: u64,
}

impl MediaHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(kind_byte(self.kind, self.version));
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.sender);
        out.extend_from_slice(&self.counter.to_be_bytes());
    }

    /// The header, its bytes, and all that follows it.
    pub fn parse(pkt: &[u8]) -> Result<(Self, &[u8], &[u8]), ProtoError> {
        if pkt.len() < HEADER_LEN + 16 || pkt.len() > MAX_MEDIA_PACKET {
            return Err(ProtoError::BadMedia);
        }
        let (kind, version) = read_kind(pkt[0]).ok_or(ProtoError::BadMedia)?;
        let epoch = u32::from_be_bytes(pkt[1..5].try_into().unwrap());
        let sender: [u8; 8] = pkt[5..13].try_into().unwrap();
        let counter = u64::from_be_bytes(pkt[13..21].try_into().unwrap());
        Ok((
            Self {
                kind,
                version,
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
            version: Version::Only,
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
        assert_eq!(Version::of(&[]), None);
    }

    #[test]
    fn the_first_byte_says_the_kind_and_the_version() {
        let light = [Version::Only, Version::Full, Version::Light].map(Version::is_light);
        assert_eq!(light, [false, false, true]);
        use MediaKind::*;
        let mut known = 0;
        for kind in [Voice, Video, Control, Sound] {
            for version in [Version::Only, Version::Full, Version::Light] {
                let byte = [kind_byte(kind, version)];
                let read = MediaKind::of(&byte).zip(Version::of(&byte));
                let allowed = kind != Control || version == Version::Only;
                assert_eq!(read, allowed.then_some((kind, version)));
                known += usize::from(allowed);
            }
        }
        assert_eq!(kind_byte(Video, Version::Light), 0x22);
        let all = (0..=255).filter(|b| MediaKind::of(&[*b]).is_some());
        assert_eq!(all.count(), known);
    }
}
