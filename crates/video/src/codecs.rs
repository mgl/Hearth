//! Which codecs there are, and which one a video of a call takes.

use serde::{Deserialize, Serialize};

/// Largest picture decoded: 4K, and then some for other proportions.
pub const MAX_PIXELS: u32 = 4096 * 2304;

/// The best first: for the same picture, HEVC takes a third more than AV1, and
/// H.264 about twice as much.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Codec {
    Av1,
    Hevc,
    H264,
}

impl Codec {
    pub const ALL: [Self; 3] = [Self::Av1, Self::Hevc, Self::H264];
}

impl std::fmt::Display for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Av1 => "AV1",
            Self::Hevc => "HEVC",
            Self::H264 => "H.264",
        })
    }
}

/// Some of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Codecs(u8);

impl Codecs {
    pub const AV1: Self = Self(1);

    pub fn has(self, c: Codec) -> bool {
        self.0 & 1 << c as u8 != 0
    }

    /// Those of both.
    pub fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub fn without(self, c: Codec) -> Self {
        Self(self.0 & !(1 << c as u8))
    }

    pub fn is_empty(self) -> bool {
        Codec::ALL.iter().all(|c| !self.has(*c))
    }

    /// As a number, for the browser's workers.
    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn from_bits(bits: u8) -> Self {
        Self(bits)
    }
}

impl FromIterator<Codec> for Codecs {
    fn from_iter<T: IntoIterator<Item = Codec>>(all: T) -> Self {
        Self(all.into_iter().fold(0, |bits, c| bits | 1 << c as u8))
    }
}

/// What a machine encodes with.
#[derive(Debug, Clone, Copy, Default)]
pub struct Means {
    pub card: Codecs,
    pub processor: Codecs,
}

/// What a video asks of an encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// The processor has little to do for it.
    Light,
    /// Better on the card, for a codec that compresses about as well.
    Heavy,
    /// The processor cannot follow.
    TooMuch,
}

/// Pixels per second from which the card is worth it: 720p at 30 pictures per
/// second, 1080p at 15. Below, the processor has little to do, and libaom
/// makes text sharper than the cards do.
const WORTH_IT: u32 = 20_000_000;

impl Load {
    /// `too_slow`: the processor was, for a video like this one.
    pub fn of((width, height): (u32, u32), fps: u32, too_slow: bool) -> Self {
        match (too_slow, width * height * fps >= WORTH_IT) {
            (true, _) => Self::TooMuch,
            (false, true) => Self::Heavy,
            (false, false) => Self::Light,
        }
    }
}

/// The codec for a video, and whether the card encodes it, given the codecs
/// that all who get it decode. Without one that suits everybody, AV1 on the
/// processor: most members read it.
pub fn choose(read: Codecs, means: Means, load: Load) -> (Codec, bool) {
    let card = means.card.and(read);
    let processor = means.processor.and(read);
    let worth_it: &[Codec] = match load {
        Load::Light => &[],
        Load::Heavy => &[Codec::Av1, Codec::Hevc],
        Load::TooMuch => &Codec::ALL,
    };
    let first = |of: &[Codec], among: Codecs| of.iter().copied().find(|c| among.has(*c));
    if let Some(c) = first(worth_it, card) {
        return (c, true);
    }
    match (first(&Codec::ALL, processor), first(&Codec::ALL, card)) {
        (Some(c), _) => (c, false),
        (None, Some(c)) => (c, true),
        (None, None) => (Codec::Av1, false),
    }
}

#[cfg(test)]
mod tests {
    use super::Codec::*;
    use super::*;

    fn set(all: &[Codec]) -> Codecs {
        all.iter().copied().collect()
    }

    #[test]
    fn a_set_has_what_was_put_in() {
        let s = set(&[Av1, H264]);
        assert_eq!(Codec::ALL.map(|c| s.has(c)), [true, false, true]);
        assert_eq!(set(&[Av1, Av1]), Codecs::AV1);
        assert_eq!(s.and(set(&[Hevc, H264])), set(&[H264]));
        assert_eq!(s.without(H264), Codecs::AV1);
        assert_eq!(s.without(Hevc), s);
        assert!(s.and(set(&[Hevc])).is_empty() && !s.is_empty());
        assert!(Codecs::from_bits(8).is_empty(), "a codec to come");
        assert_eq!(Codecs::from_bits(s.bits()), s);
        assert_eq!(Codec::ALL.map(|c| c.to_string()), ["AV1", "HEVC", "H.264"]);
    }

    #[test]
    fn small_videos_are_light() {
        use Load::*;
        for (size, fps, load) in [
            ((1280, 720), 30, Heavy),
            ((1920, 1080), 15, Heavy),
            ((1000, 1000), 20, Heavy),
            ((960, 540), 30, Light),
            ((1920, 1080), 8, Light),
        ] {
            assert_eq!(Load::of(size, fps, false), load);
            assert_eq!(Load::of(size, fps, true), TooMuch);
        }
    }

    #[test]
    fn the_most_efficient_codec_that_all_read() {
        use Load::*;
        let desktop = |card: &[Codec]| Means {
            card: set(card),
            processor: Codecs::AV1,
        };
        let all = &Codec::ALL[..];
        for (read, card, load, expected) in [
            (all, all, Heavy, (Av1, true)),
            (all, all, Light, (Av1, false)),
            // no AV1 on this card
            (all, &[Hevc, H264], Heavy, (Hevc, true)),
            (all, &[Hevc, H264], TooMuch, (Hevc, true)),
            (all, &[Hevc, H264], Light, (Av1, false)),
            // H.264 only saves a processor that cannot follow
            (&[Av1, H264], &[Hevc, H264], Heavy, (Av1, false)),
            (&[Av1, H264], &[Hevc, H264], TooMuch, (H264, true)),
            // someone does not read AV1
            (&[Hevc, H264], all, Light, (Hevc, true)),
            (&[H264], all, Heavy, (H264, true)),
            // someone reads nothing else
            (&[Av1], &[Hevc, H264], TooMuch, (Av1, false)),
            // nothing suits everybody
            (&[H264], &[Hevc], Heavy, (Av1, false)),
            (&[], all, TooMuch, (Av1, false)),
        ] {
            let chosen = choose(set(read), desktop(card), load);
            assert_eq!(chosen, expected, "{read:?} {card:?} {load:?}");
        }
        // a browser that encodes without a card, but no AV1
        let browser = Means {
            card: Codecs::default(),
            processor: set(&[Hevc, H264]),
        };
        assert_eq!(choose(set(all), browser, Light), (Hevc, false));
        assert_eq!(choose(set(&[Av1, H264]), browser, Heavy), (H264, false));
    }
}
