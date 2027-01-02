//! What is inside video packets, once open (`hearth_crypto::media`).
//!
//! A [`Piece`] of a frame:
//!
//! ```text
//! | what u8 | frame u32 BE | time ms u32 BE | index u16 BE | count u16 BE | data |
//! ```
//!
//! `what`: the source in its lowest bit, the codec in the next two, and in the
//! highest, whether it is a key frame,
//!
//! and [`Control`], in postcard.

use crate::{Codec, Codecs};
use bytes::Bytes;
use hearth_proto::IdentityKey;
use hearth_proto::media::MAX_FRAME;
use serde::{Deserialize, Serialize};

/// All but the data above.
const PIECE_HEADER: usize = 13;
/// Bytes of a frame in each packet but its last.
pub const PIECE: usize = MAX_FRAME - PIECE_HEADER;
/// Most pieces of a frame: about 1 MB, far above what the rates allow.
pub const MAX_PIECES: usize = 1024;
/// Most pieces asked for at once.
pub const MAX_ASKED: usize = 128;
const KEY: u8 = 0x80;

/// Where a video comes from. A member may show both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Source {
    Camera,
    Screen,
}

impl Source {
    pub const ALL: [Self; 2] = [Self::Camera, Self::Screen];
}

/// One version of a video. Who shows something to members that receive at
/// very different rates makes a light one beside it, and the relay gives each
/// of them one of the two. Each has its own frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stream {
    pub source: Source,
    pub light: bool,
}

impl Stream {
    pub const ALL: [Self; 4] = [
        Source::Camera.full(),
        Source::Camera.light(),
        Source::Screen.full(),
        Source::Screen.light(),
    ];
}

impl Source {
    pub const fn full(self) -> Stream {
        self.version(false)
    }

    pub const fn light(self) -> Stream {
        self.version(true)
    }

    pub const fn version(self, light: bool) -> Stream {
        let source = self;
        Stream { source, light }
    }
}

/// How many frames of each version of a video were sent so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub full: u32,
    pub light: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub source: Source,
    pub codec: Codec,
    /// Decodes without the frames before it.
    pub key: bool,
    /// One more for each frame of the source, over the whole call.
    pub frame: u32,
    /// When it was captured, on the sender's clock.
    pub time_ms: u32,
    pub index: u16,
    pub count: u16,
    pub data: Bytes,
}

impl Piece {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.clear();
        let key = if self.key { KEY } else { 0 };
        out.push(self.source as u8 | (self.codec as u8) << 1 | key);
        out.extend_from_slice(&self.frame.to_be_bytes());
        out.extend_from_slice(&self.time_ms.to_be_bytes());
        out.extend_from_slice(&self.index.to_be_bytes());
        out.extend_from_slice(&self.count.to_be_bytes());
        out.extend_from_slice(&self.data);
    }

    pub fn parse(b: Bytes) -> Option<Self> {
        let h = b.first_chunk::<PIECE_HEADER>()?;
        let source = Source::ALL[(h[0] & 1) as usize];
        let codec = *Codec::ALL.get(((h[0] & !KEY) >> 1) as usize)?;
        let u32_at = |i: usize| u32::from_be_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
        let u16_at = |i: usize| u16::from_be_bytes([h[i], h[i + 1]]);
        let p = Self {
            source,
            codec,
            key: h[0] & KEY != 0,
            frame: u32_at(1),
            time_ms: u32_at(5),
            index: u16_at(9),
            count: u16_at(11),
            data: b.slice(PIECE_HEADER..),
        };
        let last = u32::from(p.index) + 1 == u32::from(p.count);
        let sound = p.index < p.count
            && p.count as usize <= MAX_PIECES
            && if last {
                (1..=PIECE).contains(&p.data.len())
            } else {
                p.data.len() == PIECE
            };
        sound.then_some(p)
    }
}

/// The pieces of a frame; none if it is empty or too large.
pub fn split(
    source: Source,
    (codec, key): (Codec, bool),
    frame: u32,
    time_ms: u32,
    data: Bytes,
) -> impl Iterator<Item = Piece> {
    let count = data.len().div_ceil(PIECE);
    let count = if count > MAX_PIECES { 0 } else { count };
    (0..count).map(move |i| Piece {
        source,
        codec,
        key,
        frame,
        time_ms,
        index: i as u16,
        count: count as u16,
        data: data.slice(i * PIECE..data.len().min((i + 1) * PIECE)),
    })
}

/// What a member tells the others about videos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    /// What we show, and how much of each source was sent so far, so
    /// that those who missed the last one know. Said again every second while we show
    /// something, and when that changes.
    Showing {
        camera: Option<Sent>,
        screen: Option<Sent>,
    },
    /// To `of`: send these pieces of a frame again, all of them if none is
    /// given.
    Again {
        of: IdentityKey,
        stream: Stream,
        frame: u32,
        pieces: Vec<u16>,
    },
    /// To `of`: start over with a key frame.
    Refresh { of: IdentityKey, stream: Stream },
    /// The codecs we decode. Said to those who show something: at once, when it
    /// changes, and now and then.
    Decodes(Codecs),
}

impl Control {
    pub fn write(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("it always encodes")
    }

    pub fn parse(b: &[u8]) -> Option<Self> {
        let c: Self = postcard::from_bytes(b).ok()?;
        match &c {
            Self::Again { pieces, .. } if pieces.len() > MAX_ASKED => None,
            _ => Some(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_in_pieces_and_back() {
        let data: Bytes = (0..PIECE * 2 + 7)
            .map(|i| i as u8)
            .collect::<Vec<_>>()
            .into();
        let pieces: Vec<Piece> = split(
            Source::Screen,
            (Codec::H264, true),
            0x0102_0304,
            99,
            data.clone(),
        )
        .collect();
        assert_eq!(pieces.len(), 3);
        let mut out = Vec::new();
        let mut back = Vec::new();
        for (i, p) in pieces.iter().enumerate() {
            p.write(&mut out);
            assert!(out.len() <= MAX_FRAME);
            let q = Piece::parse(out.clone().into()).unwrap();
            assert_eq!(&q, p);
            assert_eq!((q.index, q.count, q.key), (i as u16, 3, true));
            back.extend_from_slice(&q.data);
        }
        assert_eq!(back, data);
        assert_eq!(out[..13], [0x85, 1, 2, 3, 4, 0, 0, 0, 99, 0, 2, 0, 3]);
        let one =
            |n: usize| split(Source::Camera, (Codec::Av1, false), 1, 0, vec![0; n].into()).count();
        assert_eq!((one(0), one(1), one(PIECE), one(PIECE + 1)), (0, 1, 1, 2));
        assert_eq!(
            (one(PIECE * MAX_PIECES), one(PIECE * MAX_PIECES + 1)),
            (MAX_PIECES, 0)
        );
    }

    #[test]
    fn malformed_pieces_are_refused() {
        let with = |source: u8, index: u16, count: u16, len: usize| {
            let mut b = vec![source, 0, 0, 0, 1, 0, 0, 0, 0];
            b.extend(index.to_be_bytes());
            b.extend(count.to_be_bytes());
            b.resize(13 + len, 0);
            Piece::parse(b.into())
        };
        assert!(!with(0, 0, 1, 1).unwrap().key);
        assert!(with(0x80, 0, 1, 1).unwrap().key);
        assert!(with(1, 0, 1, PIECE).is_some());
        let what = |b| with(b, 0, 1, 1).map(|p| (p.source, p.codec));
        assert_eq!(what(0x82), Some((Source::Camera, Codec::Hevc)));
        assert_eq!(what(5), Some((Source::Screen, Codec::H264)));
        for none in [6, 7, 8, 0x40, 0xFF] {
            assert_eq!(what(none), None, "no such codec");
        }
        assert!(with(0, 0, 1, 0).is_none(), "empty");
        assert!(with(0, 0, 1, PIECE + 1).is_none(), "too long");
        assert!(
            with(0, 0, 2, PIECE - 1).is_none(),
            "short, and not the last"
        );
        assert!(with(0, 1, 1, 1).is_none(), "past the end");
        assert!(with(0, 1, 1, PIECE).is_none(), "past the end");
        assert!(with(0, 0, 0, 1).is_none());
        assert!(with(0, u16::MAX, u16::MAX, 1).is_none());
        assert!(with(0, 0, MAX_PIECES as u16, PIECE).is_some());
        assert!(with(0, 0, MAX_PIECES as u16 + 1, PIECE).is_none());
        assert!(Piece::parse(Bytes::from_static(&[0; 12])).is_none());
    }

    #[test]
    fn controls_and_their_limit() {
        let again = |n: usize| Control::Again {
            of: [7; 32],
            stream: Source::Screen.light(),
            frame: 5,
            pieces: vec![1; n],
        };
        for c in [
            Control::Showing {
                camera: Some(Sent { full: 3, light: 1 }),
                screen: None,
            },
            again(0),
            again(MAX_ASKED),
            Control::Refresh {
                of: [7; 32],
                stream: Source::Camera.full(),
            },
            Control::Decodes(Codecs::AV1),
        ] {
            assert_eq!(Control::parse(&c.write()), Some(c));
        }
        assert_eq!(Control::parse(&again(MAX_ASKED + 1).write()), None);
        assert_eq!(Control::parse(&[9]), None);
        assert!(again(MAX_ASKED).write().len() < PIECE);
    }
}
