//! How a file holds the frames of a video, and how decoders take them.

use super::Unplayable;
use hearth_video::Codec;
use symphonia::core::codecs::video::VideoCodecId;
use symphonia::core::codecs::video::well_known as codecs;

pub(super) struct Coded {
    pub codec: Codec,
    /// What a decoder must read first, which the file says once.
    start: Vec<u8>,
    /// Bytes of the length before each unit; AV1 has none.
    length: usize,
    started: bool,
}

const UNIT: [u8; 4] = [0, 0, 0, 1];
/// Marks the frames of a stream in AV1. Files leave it out.
const FRAME: [u8; 2] = [0x12, 0];

/// As people know it.
fn name(codec: VideoCodecId) -> &'static str {
    match codec {
        codecs::CODEC_ID_VP8 => "VP8",
        codecs::CODEC_ID_VP9 => "VP9",
        codecs::CODEC_ID_MPEG4 => "MPEG-4",
        _ => "?",
    }
}

impl Coded {
    /// `config`: what the file says of the video.
    pub fn new(codec: VideoCodecId, config: &[u8]) -> Result<Self, Unplayable> {
        let sets = |read: Option<_>| read.ok_or_else(|| Unplayable::Broken("no settings".into()));
        let (codec, (start, length)) = match codec {
            // four bytes, then what may not be said again
            codecs::CODEC_ID_AV1 => {
                let start = config.get(4..).unwrap_or_default().to_vec();
                (Codec::Av1, (start, 0))
            }
            codecs::CODEC_ID_H264 => (Codec::H264, sets(avc(config))?),
            codecs::CODEC_ID_HEVC => (Codec::Hevc, sets(hevc(config))?),
            other => return Err(Unplayable::Codec(name(other).into())),
        };
        Ok(Self {
            codec,
            start,
            length,
            started: false,
        })
    }

    /// Whether cards read such pictures, as far as the settings say: those of
    /// 8 bits, with fewer colors than points.
    pub fn is_plain(&self) -> bool {
        let key = match self.codec {
            // its frames say
            Codec::Av1 => return true,
            Codec::H264 => [0x65, 0x80].as_slice(),
            Codec::Hevc => &[19 << 1, 1, 0x80],
        };
        let frame = [&self.start, &UNIT[..], key].concat();
        hearth_video::hardware::start(self.codec, &frame).is_some()
    }

    /// The next packet is the first that a decoder gets.
    pub fn restart(&mut self) {
        self.started = false;
    }

    /// A packet as decoders take it: with marks instead of lengths.
    pub fn frame(&mut self, packet: &[u8]) -> Result<Vec<u8>, String> {
        let start = match self.started {
            true => &[],
            false => &self.start[..],
        };
        let mut out = Vec::with_capacity(start.len() + packet.len() + 16);
        if self.codec == Codec::Av1 {
            out.extend(FRAME);
            out.extend_from_slice(start);
            out.extend_from_slice(packet.strip_prefix(&FRAME).unwrap_or(packet));
        } else {
            out.extend_from_slice(start);
            for unit in self.units(packet) {
                out.extend(UNIT);
                out.extend_from_slice(unit.ok_or("a unit is cut")?);
            }
        }
        self.started = true;
        Ok(out)
    }

    /// Whether this packet is decoded without those before it.
    pub fn is_whole(&self, packet: &[u8]) -> bool {
        let first = |of: fn(u8) -> bool| {
            let mut units = self.units(packet).flatten();
            units.any(|u| u.first().is_some_and(|b| of(*b)))
        };
        match self.codec {
            // what says how all are made comes first
            Codec::Av1 => {
                let packet = packet.strip_prefix(&FRAME).unwrap_or(packet);
                packet.first().is_some_and(|b| b >> 3 & 15 == 1)
            }
            Codec::H264 => first(|b| b & 31 == 5),
            Codec::Hevc => first(|b| (16..=21).contains(&(b >> 1 & 63))),
        }
    }

    /// Whether no other picture is made from this one.
    pub fn is_spare(&self, packet: &[u8]) -> bool {
        // HEVC is for cards, which are in time; AV1 says it far in its headers
        if self.codec != Codec::H264 {
            return false;
        }
        let first = self.units(packet).flatten().filter_map(|u| u.first());
        let mut slices = first.filter(|b| matches!(**b & 31, 1 | 5)).peekable();
        slices.peek().is_some() && slices.all(|b| b >> 5 & 3 == 0)
    }

    /// The units of a packet; `None` for one that is cut, the last.
    fn units<'a>(&self, mut packet: &'a [u8]) -> impl Iterator<Item = Option<&'a [u8]>> + use<'a> {
        // never none, which would give the same packet without end
        let length = self.length.max(1);
        std::iter::from_fn(move || {
            if packet.is_empty() {
                return None;
            }
            let unit = packet.split_at_checked(length).and_then(|(n, rest)| {
                let n = n.iter().fold(0, |n, b| n * 256 + usize::from(*b));
                rest.split_at_checked(n)
            });
            packet = unit.map_or(&[], |(_, rest)| rest);
            Some(unit.map(|(unit, _)| unit))
        })
    }
}

/// Take `count` sets, each after its length, as units.
fn sets<'a>(count: u16, mut from: &'a [u8], out: &mut Vec<u8>) -> Option<&'a [u8]> {
    for _ in 0..count {
        let (size, after) = from.split_first_chunk::<2>()?;
        let (set, after) = after.split_at_checked(u16::from_be_bytes(*size).into())?;
        out.extend(UNIT);
        out.extend_from_slice(set);
        from = after;
    }
    Some(from)
}

/// The parameter sets of an `avcC` box as units, and the size of a length.
fn avc(config: &[u8]) -> Option<(Vec<u8>, usize)> {
    let length = usize::from(config.get(4)? & 3) + 1;
    let mut out = Vec::new();
    let mut rest = config.get(5..)?;
    for mask in [0x1f, 0xff] {
        let (count, after) = rest.split_first()?;
        rest = sets(u16::from(count & mask), after, &mut out)?;
    }
    Some((out, length))
}

/// The same of an `hvcC` box, whose sets come by kind.
fn hevc(config: &[u8]) -> Option<(Vec<u8>, usize)> {
    let length = usize::from(config.get(21)? & 3) + 1;
    let mut out = Vec::new();
    let (kinds, mut rest) = config.get(22..)?.split_first()?;
    for _ in 0..*kinds {
        let (count, after) = rest.get(1..)?.split_first_chunk::<2>()?;
        rest = sets(u16::from_be_bytes(*count), after, &mut out)?;
    }
    Some((out, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h264() -> Coded {
        // no set, and lengths of two bytes
        Coded::new(codecs::CODEC_ID_H264, &[1, 0, 0, 0, 0xFD, 0xE0, 0]).unwrap()
    }

    fn packet(units: &[&[u8]]) -> Vec<u8> {
        let units = units.iter();
        units
            .flat_map(|u| [&[0, u.len() as u8], *u].concat())
            .collect()
    }

    #[test]
    fn a_picture_is_spare_if_all_of_it_is() {
        let c = h264();
        let (key, kept, spare, notes): (&[u8], &[u8], &[u8], &[u8]) =
            (&[0x65, 1], &[0x41, 1], &[0x01, 1], &[0x06, 1]);
        for (units, whole, is_spare) in [
            (&[notes, key][..], true, false),
            (&[kept], false, false),
            (&[notes, spare, spare], false, true),
            (&[spare, kept], false, false),
            (&[notes], false, false),
            (&[], false, false),
        ] {
            let p = packet(units);
            assert_eq!((c.is_whole(&p), c.is_spare(&p)), (whole, is_spare), "{p:?}");
        }
        let av1 = Coded::new(codecs::CODEC_ID_AV1, &[]).unwrap();
        assert!(!av1.is_spare(&[1, 1]) && av1.is_whole(&[0x12, 0, 0x0A, 1]));
        assert!(av1.is_whole(&[0x0A, 1]) && !av1.is_whole(&[0x32, 1]));
        let hevc = Coded {
            codec: Codec::Hevc,
            ..h264()
        };
        // of which kind, in the middle of the first byte
        for (kind, whole) in [(1, false), (15, false), (16, true), (21, true), (22, false)] {
            for around in [0, 0x80, 1, 0x81] {
                let p = packet(&[&[kind << 1 | around, 1]]);
                assert_eq!(hevc.is_whole(&p), whole, "{kind} {around}");
            }
        }
    }

    #[test]
    fn a_long_unit_is_whole() {
        let unit = [0x65; 0x0203];
        let p = [&[2, 3], &unit[..], &[0, 1, 9]].concat();
        let units: Vec<_> = h264().units(&p).collect();
        assert_eq!(units, [Some(&unit[..]), Some(&[9])]);
    }

    #[test]
    fn a_decoder_gets_marks_and_the_settings_once() {
        let mut c = h264();
        c.start = [&UNIT[..], b"set"].concat();
        let p = packet(&[&[0x65, 1], &[0x65, 2]]);
        let units = [&UNIT[..], &[0x65, 1], &UNIT, &[0x65, 2]].concat();
        let first = [&c.start[..], &units].concat();
        assert_eq!(c.frame(&p), Ok(first.clone()));
        assert_eq!(c.frame(&p), Ok(units));
        c.restart();
        assert_eq!(c.frame(&p), Ok(first));
        assert!(c.frame(&p[..5]).is_err());
        let mut av1 = Coded::new(codecs::CODEC_ID_AV1, b"\x81\0\0\0set").unwrap();
        assert_eq!(av1.frame(b"one"), Ok(b"\x12\0setone".to_vec()));
        assert_eq!(av1.frame(b"\x12\0two"), Ok(b"\x12\0two".to_vec()));
    }

    #[test]
    fn the_settings_of_each_kind() {
        let mut config = vec![0; 21];
        config.extend([0xFF, 2]);
        config.extend(b"\x20\0\x01\0\x02v1\x21\0\x02\0\x02s1\0\x02s2");
        let sets = b"\0\0\0\x01v1\0\0\0\x01s1\0\0\0\x01s2".to_vec();
        assert_eq!(hevc(&config), Some((sets, 4)));
        for n in 0..config.len() {
            assert_eq!(hevc(&config[..n]), None, "{n}");
        }
        let config = b"\x01\0\0\0\xFD\xE1\0\x02s1\x01\0\x02p1";
        let sets = b"\0\0\0\x01s1\0\0\0\x01p1".to_vec();
        assert_eq!(avc(config), Some((sets, 2)));
        for n in 0..config.len() {
            assert_eq!(avc(&config[..n]), None, "{n}");
        }
        assert!(!h264().is_plain(), "it has no set");
        for (other, name) in [
            (codecs::CODEC_ID_VP8, "VP8"),
            (codecs::CODEC_ID_VP9, "VP9"),
            (codecs::CODEC_ID_MPEG4, "MPEG-4"),
            (codecs::CODEC_ID_THEORA, "?"),
        ] {
            let other = Coded::new(other, &[]).err();
            assert_eq!(other, Some(Unplayable::Codec(name.into())));
        }
    }
}
