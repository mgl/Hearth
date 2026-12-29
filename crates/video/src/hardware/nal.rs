//! H.264 and HEVC, as streams with start codes ("Annex B"): whether a frame is
//! a key frame, and what has to be known of a video before a driver decodes
//! it.
//!
//! Section numbers are those of the H.264 and HEVC specifications.

use super::bits::{Reader, Sequence};
use crate::Codec;
use crate::picture::Colors;

pub const START: [u8; 4] = [0, 0, 0, 1];

/// The frames of an encoder, in order.
pub struct Stream {
    codec: Codec,
    /// The last parameter sets, which some drivers write once.
    sets: Vec<u8>,
}

impl Stream {
    pub fn new(codec: Codec) -> Self {
        Self {
            codec,
            sets: Vec::new(),
        }
    }

    /// A frame as others get it, and whether it is a key frame: it then has
    /// its parameter sets.
    pub fn frame(&mut self, data: &[u8]) -> Result<(Vec<u8>, bool), String> {
        let Some(key) = is_key(self.codec, data) else {
            return Err(format!("{} encoder: that is no frame", self.codec));
        };
        let sets = sets(self.codec, data);
        if !sets.is_empty() {
            self.sets = sets;
        } else if key {
            return Ok(([&self.sets, data].concat(), true));
        }
        Ok((data.to_vec(), key))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Of a picture, which nothing before it is needed for, or not.
    Slice {
        key: bool,
    },
    /// The sequence's, with the size and the colors.
    Sequence,
    /// Other parameters.
    Set,
    Other,
}

/// (7.4.1 of H.264, 7.4.2.2 of HEVC.)
fn kind(codec: Codec, unit: &[u8]) -> Kind {
    let Some(first) = unit.first() else {
        return Kind::Other;
    };
    match (codec, first & 31, first >> 1 & 63) {
        (Codec::H264, 5, _) | (Codec::Hevc, _, 16..=21) => Kind::Slice { key: true },
        (Codec::H264, 1, _) | (Codec::Hevc, _, 0..=9) => Kind::Slice { key: false },
        (Codec::H264, 7, _) | (Codec::Hevc, _, 33) => Kind::Sequence,
        (Codec::H264, 8, _) | (Codec::Hevc, _, 32 | 34) => Kind::Set,
        _ => Kind::Other,
    }
}

/// The units of a stream, without their start codes.
pub fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut left = after_start(data);
    std::iter::from_fn(move || {
        let from = left?;
        let end = from.windows(3).position(|w| *w == START[1..]);
        let (unit, rest) = from.split_at(end.unwrap_or(from.len()));
        left = rest.strip_prefix(&START[1..]);
        // zeros before the next start code are not part of it
        let len = unit
            .iter()
            .rposition(|b| *b != 0)
            .map_or(0, |last| last + 1);
        Some(&unit[..len])
    })
}

fn after_start(data: &[u8]) -> Option<&[u8]> {
    let at = data.windows(3).position(|w| *w == START[1..])?;
    data[at..].strip_prefix(&START[1..])
}

/// `None` without a picture.
pub fn is_key(codec: Codec, data: &[u8]) -> Option<bool> {
    units(data).find_map(|u| match kind(codec, u) {
        Kind::Slice { key } => Some(key),
        _ => None,
    })
}

/// The parameter sets, each after a start code.
fn sets(codec: Codec, data: &[u8]) -> Vec<u8> {
    let sets = units(data).filter(|u| matches!(kind(codec, u), Kind::Sequence | Kind::Set));
    sets.flat_map(|u| [&START, u].concat()).collect()
}

/// Of a key frame that comes with its parameter sets, from which a decoder can
/// start; `None` for the others, and for what is not 8 bit 4:2:0.
pub fn start(codec: Codec, frame: &[u8]) -> Option<Sequence> {
    if is_key(codec, frame) != Some(true) {
        return None;
    }
    let unit = units(frame).find(|u| kind(codec, u) == Kind::Sequence)?;
    let body = unescaped(unit);
    let mut r = Reader { data: &body, at: 0 };
    let ((width, height), colors) = match codec {
        Codec::Hevc => hevc(&mut r)?,
        _ => h264(&mut r)?,
    };
    Some(Sequence {
        codec,
        width,
        height,
        colors,
        level: 0,
        tier: false,
        header: sets(codec, frame),
    })
}

/// Without the bytes that keep start codes out of a unit (7.4.1.1).
fn unescaped(unit: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for b in unit {
        if zeros >= 2 && *b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if *b == 0 { zeros + 1 } else { 0 };
        out.push(*b);
    }
    out
}

/// The numbers of these headers (9.1 of H.264, 9.2 of HEVC).
trait Numbers {
    /// `ue(v)`.
    fn number(&mut self) -> Option<u32>;
    /// So many bits, or numbers, that do not matter here.
    fn skip(&mut self, bits: usize) -> Option<()>;
    fn skip_numbers(&mut self, count: u32) -> Option<()>;
}

impl Numbers for Reader<'_> {
    fn number(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
        }
        (zeros < 32).then_some(())?;
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }

    fn skip(&mut self, bits: usize) -> Option<()> {
        self.at += bits;
        (self.at <= self.data.len() * 8).then_some(())
    }

    fn skip_numbers(&mut self, count: u32) -> Option<()> {
        (0..count).try_for_each(|_| self.number().map(|_| ()))
    }
}

type Size = (u32, u32);

/// What is left of a side once cropped by so many times 2 at both ends.
fn cropped(side: u32, (a, b): (u32, u32)) -> Option<u32> {
    let less = a.checked_add(b)?.checked_mul(2)?;
    side.checked_sub(less).filter(|s| *s > 0)
}

/// Whether a picture is cropped, and by how much: left, right, top, bottom.
fn crop(r: &mut Reader) -> Option<[u32; 4]> {
    Some(match r.bit()? {
        true => [r.number()?, r.number()?, r.number()?, r.number()?],
        false => [0; 4],
    })
}

/// 4:2:0 of 8 bits.
fn plain(r: &mut Reader, chroma: u32) -> Option<()> {
    (chroma == 1 && r.number()? == 0 && r.number()? == 0).then_some(())
}

/// A sequence parameter set (7.3.2.1.1 of H.264).
fn h264(r: &mut Reader) -> Option<(Size, Colors)> {
    r.skip(8)?;
    let profile = r.bits(8)?;
    r.skip(16)?;
    r.number()?;
    // baseline, main and extended have no other colors
    if !matches!(profile, 66 | 77 | 88) {
        let chroma = r.number()?;
        plain(r, chroma)?;
        r.skip(1)?;
        if r.bit()? {
            for i in 0..8 {
                if r.bit()? {
                    scaling_list(r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.number()?;
    match r.number()? {
        0 => r.skip_numbers(1)?,
        1 => {
            r.skip(1)?;
            r.skip_numbers(2)?;
            let count = r.number()?;
            r.skip_numbers(count)?;
        }
        _ => {}
    }
    r.number()?;
    r.skip(1)?;
    let mut side = || r.number()?.checked_add(1)?.checked_mul(16);
    let (width, height) = (side()?, side()?);
    // whole pictures only
    r.bit()?.then_some(())?;
    r.skip(1)?;
    let [left, right, top, bottom] = crop(r)?;
    let size = (
        cropped(width, (left, right))?,
        cropped(height, (top, bottom))?,
    );
    Some((size, colors(r).unwrap_or(Colors::OURS)))
}

/// (7.3.2.1.1.1 of H.264.)
fn scaling_list(r: &mut Reader, len: u32) -> Option<()> {
    let mut last = 8;
    for _ in 0..len {
        let n = r.number()?;
        // se(v): 1, -1, 2, -2...
        let size = i64::from(n.div_ceil(2));
        last += if n % 2 == 1 { size } else { -size };
        last = last.rem_euclid(256);
        if last == 0 {
            break; // the rest is as the last one
        }
    }
    Some(())
}

/// A sequence parameter set (7.3.2.2 of HEVC).
fn hevc(r: &mut Reader) -> Option<(Size, Colors)> {
    r.skip(16 + 4)?;
    let layers = r.bits(3)?;
    // what it needs of a decoder (7.3.3)
    r.skip(1 + 96)?;
    if layers > 0 {
        let said = r.bits(16)?;
        for i in 0..layers {
            let of = said >> (14 - 2 * i);
            r.skip(if of & 2 != 0 { 88 } else { 0 })?;
            r.skip(if of & 1 != 0 { 8 } else { 0 })?;
        }
    }
    r.number()?;
    let chroma = r.number()?;
    let (width, height) = (r.number()?, r.number()?);
    let [left, right, top, bottom] = crop(r)?;
    plain(r, chroma)?;
    let size = (
        cropped(width, (left, right))?,
        cropped(height, (top, bottom))?,
    );
    let colors = hevc_colors(r, layers).unwrap_or(Colors::OURS);
    Some((size, colors))
}

/// What is between the size and the colors. `None` with tools that no encoder
/// for calls uses, too: lists of scales, and sets of pictures told by others.
fn hevc_colors(r: &mut Reader, layers: u32) -> Option<Colors> {
    let order_bits = r.number()?.checked_add(4)?;
    let each = r.bit()?;
    r.skip_numbers(3 * if each { layers + 1 } else { 1 })?;
    r.skip_numbers(6)?;
    (!r.bit()?).then_some(())?;
    r.skip(2)?;
    if r.bit()? {
        r.skip(8)?;
        r.skip_numbers(2)?;
        r.skip(1)?;
    }
    // the pictures that others are made from (7.3.7)
    for i in 0..r.number()? {
        if i > 0 {
            (!r.bit()?).then_some(())?;
        }
        for _ in 0..r.number()?.checked_add(r.number()?)? {
            r.number()?;
            r.skip(1)?;
        }
    }
    if r.bit()? {
        for _ in 0..r.number()? {
            r.skip(order_bits as usize + 1)?;
        }
    }
    r.skip(2)?;
    colors(r)
}

/// The start of what is said of how to show it, the same in both (E.1.1,
/// E.2.1); `None` if the colors are not told.
fn colors(r: &mut Reader) -> Option<Colors> {
    r.bit()?.then_some(())?;
    if r.bit()? && r.bits(8)? == 255 {
        r.skip(32)?;
    }
    if r.bit()? {
        r.skip(1)?;
    }
    r.bit()?.then_some(())?;
    r.skip(3)?;
    let full = r.bit()?;
    let bt601 = r.bit()? && {
        r.skip(16)?;
        matches!(r.bits(8)?, 5 | 6)
    };
    Some(Colors { bt601, full })
}

/// The frames of a file, which start with a delimiter.
pub fn frames(codec: Codec, file: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let mut left = units(file).peekable();
    let delimiter = move |u: &&[u8]| match codec {
        Codec::Hevc => u.first().is_some_and(|b| b >> 1 == 35),
        _ => u.first().is_some_and(|b| b & 31 == 9),
    };
    std::iter::from_fn(move || {
        let mut frame = [&START, left.next()?].concat();
        while let Some(u) = left.next_if(|u| !delimiter(u)) {
            frame.extend(START);
            frame.extend(u);
        }
        Some(frame)
    })
}

/// The units of a frame each after its length, as Apple's codecs take them,
/// without the parameter sets.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn with_lengths(codec: Codec, frame: &[u8]) -> Vec<u8> {
    let wanted = units(frame).filter(|u| !matches!(kind(codec, u), Kind::Sequence | Kind::Set));
    wanted
        .flat_map(|u| [&(u.len() as u32).to_be_bytes()[..], u].concat())
        .collect()
}

/// And back; `None` if one is not whole.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn with_start_codes(mut frame: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(frame.len());
    while !frame.is_empty() {
        let (len, rest) = frame.split_first_chunk()?;
        let (unit, rest) = rest.split_at_checked(u32::from_be_bytes(*len) as usize)?;
        out.extend(START);
        out.extend(unit);
        frame = rest;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::Codec::{H264, Hevc};
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let digits = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap();
        (0..s.len()).step_by(2).map(digits).collect()
    }

    fn slice(codec: Codec, key: bool) -> [u8; 3] {
        match (codec, key) {
            (H264, true) => [0x65, 9, 9],
            (H264, false) => [0x41, 9, 9],
            (_, true) => [19 << 1, 1, 9],
            (_, false) => [1 << 1, 1, 9],
        }
    }

    fn stream(units: &[&[u8]]) -> Vec<u8> {
        units.iter().flat_map(|u| [&START, *u].concat()).collect()
    }

    fn told(codec: Codec, sps: &[u8]) -> Option<(Size, Colors)> {
        let s = start(codec, &stream(&[sps, &slice(codec, true)]))?;
        assert_eq!((s.codec, s.header), (codec, stream(&[sps])));
        Some(((s.width, s.height), s.colors))
    }

    const FULL: Colors = Colors {
        bt601: false,
        full: true,
    };
    const BT601: Colors = Colors {
        bt601: true,
        full: false,
    };
    const BOTH: Colors = Colors {
        bt601: true,
        full: true,
    };

    #[test]
    fn what_x264_and_x265_say_of_their_videos() {
        let ours = Colors::OURS;
        for (codec, sps, size, colors) in [
            (
                H264,
                "6742c00ada11fe7c05a810100a000003000200000300641e244d40",
                (64, 36),
                ours,
            ),
            (
                H264,
                "67640028acd940780227e5c05b81010320000003002000000641e30632c0",
                (1920, 1080),
                BOTH,
            ),
            (
                H264,
                "6742c032d9002800b5b011000003000100000300320f183248",
                (2560, 1440),
                ours,
            ),
            // from a browser
            (
                H264,
                "67640c1eac18d01405ff2cdc0434041e1108d4",
                (640, 360),
                FULL,
            ),
            (
                H264,
                "6764000aacd94426c05a810102a0000003002000000641e244b2c0",
                (64, 64),
                BT601,
            ),
            (
                Hevc,
                "42010101600000030090000003000003001ea020829f796566b932bc05a81010082000000300200000030321",
                (64, 36),
                ours,
            ),
            (
                Hevc,
                "420101016000000300900000030000030078a003c480110724996566924caf016e04040a08000003000800000300c840",
                (1922, 1082),
                BOTH,
            ),
            (
                Hevc,
                "420101016000000300900000030000030096a001402005a165959a4932bc05a02000000300200000030321",
                (2560, 1440),
                ours,
            ),
            // with lists of scales, the colors are not looked for
            (
                Hevc,
                "42010101600000030090000003000003001ea020810596566924e5780b7020205040000003004000000642",
                (64, 64),
                ours,
            ),
        ] {
            let sps = hex(sps);
            assert_eq!(told(codec, &sps), Some((size, colors)), "{sps:x?}");
            for len in 0..8 {
                assert_eq!(told(codec, &sps[..len]), None, "{len} bytes");
            }
        }
        // 10 bits, 4:4:4
        for (codec, sps) in [
            (
                H264,
                "676e000aa6cd94426c05a810100a000003000200000300641e244b2c",
            ),
            (
                H264,
                "67f4000a919b2884d80b50202014000003000400000300c83c489658",
            ),
            (
                Hevc,
                "42010102200000030090000003000003001ea0208104d96566924caf016a04040208000003000800000300c840",
            ),
        ] {
            assert_eq!(told(codec, &hex(sps)), None);
        }
    }

    /// Writes a header.
    #[derive(Default, Clone)]
    struct Writer(Vec<bool>);

    impl Writer {
        fn bits(&mut self, n: u32, v: u64) -> &mut Self {
            self.0.extend((0..n).rev().map(|i| v >> i & 1 == 1));
            self
        }

        fn numbers(&mut self, all: &[u32]) -> &mut Self {
            for v in all {
                let v = u64::from(*v) + 1;
                let len = v.ilog2();
                self.bits(len, 0).bits(len + 1, v);
            }
            self
        }

        /// How to show it: another shape, overscan, then the colors.
        fn colors(&mut self, matrix: Option<u64>, full: bool) -> &mut Self {
            self.bits(1, 1).bits(1, 1).bits(8, 255).bits(32, 0x40003);
            self.bits(2, 0b11)
                .bits(1, 1)
                .bits(3, 5)
                .bits(1, full.into());
            match matrix {
                Some(m) => self.bits(1, 1).bits(16, 0x0101).bits(8, m),
                None => self.bits(1, 0),
            }
        }

        /// With its last bit, and escaped.
        fn unit(&self) -> Vec<u8> {
            let mut bits = self.0.clone();
            bits.push(true);
            let byte =
                |b: &[bool]| (0..8).fold(0, |v, i| v * 2 + b.get(i).is_some_and(|b| *b) as u8);
            let mut out: Vec<u8> = Vec::new();
            for b in bits.chunks(8).map(byte) {
                if out.ends_with(&[0, 0]) && b <= 3 {
                    out.push(3);
                }
                out.push(b);
            }
            out
        }
    }

    fn sps(profile: u64) -> Writer {
        let mut w = Writer::default();
        w.bits(8, 0x67)
            .bits(8, profile)
            .bits(16, 0x0028)
            .numbers(&[3]);
        w
    }

    /// 640 × 480 less 6 and 14, whole pictures or not.
    fn size(w: &mut Writer, whole: u64) -> &mut Writer {
        w.numbers(&[4]).bits(1, 0).numbers(&[39, 29]).bits(1, whole);
        w.bits(1, 1).bits(1, 1).numbers(&[1, 2, 3, 4])
    }

    #[test]
    fn a_header_of_h264_with_all_it_may_have() {
        let after = |count: &[u32]| {
            let mut w = sps(66);
            // the order of the pictures, told by a list
            w.numbers(&[5]).numbers(&[1]).bits(1, 1).numbers(&[7, 8]);
            w.numbers(&[count.len() as u32]).numbers(count);
            w
        };
        let small = (634, 466);
        for (matrix, full, colors) in [
            (Some(1), false, Colors::OURS),
            (Some(4), true, FULL),
            (Some(5), false, BT601),
            (Some(6), true, BOTH),
            (Some(7), true, FULL),
            (None, true, FULL),
        ] {
            let mut w = after(&[9, 0, 300]);
            size(&mut w, 1).colors(matrix, full);
            assert_eq!(told(H264, &w.unit()), Some((small, colors)));
        }
        let mut w = after(&[]);
        size(&mut w, 1).bits(1, 0);
        assert_eq!(told(H264, &w.unit()), Some((small, Colors::OURS)));
        // half pictures
        let mut w = after(&[]);
        size(&mut w, 0).bits(1, 0);
        assert_eq!(told(H264, &w.unit()), None);
        // the order is that of the frames
        let mut w = sps(77);
        w.numbers(&[5, 2]);
        size(&mut w, 1).bits(1, 0);
        assert_eq!(told(H264, &w.unit()), Some((small, Colors::OURS)));
        // nothing is left once cropped
        for (left, right, some) in [
            (159, 160, true),
            (160, 160, false),
            (u32::MAX - 1, 9, false),
        ] {
            let mut w = sps(88);
            w.numbers(&[0, 2, 1]).bits(1, 0).numbers(&[39, 29]);
            w.bits(3, 0b111).numbers(&[left, right, 0, 0]).bits(1, 0);
            assert_eq!(told(H264, &w.unit()).is_some(), some, "{left} {right}");
        }
        let mut w = sps(66);
        w.numbers(&[0, 2, 1])
            .bits(1, 0)
            .numbers(&[1 << 28, 1])
            .bits(8, 0xFF);
        assert_eq!(told(H264, &w.unit()), None, "too large to be true");
    }

    #[test]
    fn lists_of_scales_are_skipped() {
        // up by 1 then down by 1, whole ones and two that end sooner, down to
        // 0; the last two are the large ones
        let mut w = sps(100);
        w.numbers(&[1, 0, 0]).bits(1, 0).bits(1, 1);
        w.bits(1, 1).numbers(&[1, 2].repeat(8));
        w.bits(1, 1).numbers(&[16]);
        w.bits(1, 1).numbers(&[2, 14]);
        w.bits(1, 1).numbers(&[15, 32]).bits(1, 0);
        w.bits(1, 1).numbers(&[1, 2].repeat(8));
        w.bits(1, 1).numbers(&[1, 2].repeat(32));
        w.bits(1, 1).numbers(&[1, 2, 16]);
        w.numbers(&[5, 0, 6]);
        size(&mut w, 1).colors(Some(6), false);
        assert_eq!(told(H264, &w.unit()), Some(((634, 466), BT601)));
        // each one alone, whole or not
        for i in 0..8 {
            let whole = [1, 2].repeat(if i < 6 { 8 } else { 32 });
            for list in [&whole[..], &[16], &[2, 14], &[15, 32]] {
                let mut w = sps(100);
                w.numbers(&[1, 0, 0]).bits(1, 0).bits(1, 1);
                w.bits(i, 0).bits(1, 1).numbers(list);
                w.bits(7 - i, 0).numbers(&[5, 0, 6]);
                size(&mut w, 1).colors(Some(6), false);
                let got = told(H264, &w.unit());
                assert_eq!(got, Some(((634, 466), BT601)), "list {i}: {list:?}");
            }
        }
    }

    #[test]
    fn whatever_a_header_says_it_is_read_or_refused() {
        let mut large = sps(100);
        large.numbers(&[1, 0, 0]).bits(1, 0).bits(2, 3);
        large.numbers(&[u32::MAX - 1; 3]);
        assert_eq!(told(H264, &large.unit()), None);
        let samples = [
            (
                H264,
                "6764000aacd94426c05a810102a0000003002000000641e244b2c0",
            ),
            (
                Hevc,
                "420101016000000300900000030000030078a003c480110724996566924caf016e04040a08000003000800000300c840",
            ),
        ];
        let mut noise = 1u32;
        for (codec, sps) in samples {
            for _ in 0..20_000 {
                let mut sps = hex(sps);
                for _ in 0..3 {
                    noise ^= noise << 13;
                    noise ^= noise >> 17;
                    noise ^= noise << 5;
                    let at = 2 + noise as usize % (sps.len() - 2);
                    sps[at] = (noise >> 16) as u8;
                }
                let _ = start(codec, &stream(&[&sps, &slice(codec, true)]));
            }
        }
    }

    /// With what it needs of decoders for four layers.
    fn hevc_sps(order_bits: u32, lists: u64) -> Writer {
        let mut w = Writer::default();
        w.bits(16, 0x4201).bits(4, 0).bits(3, 3).bits(1, 1);
        w.bits(64, 0x0160_0000_0000_0000).bits(32, 0x5A);
        // the first says its profile and its level, the second its level, the
        // last its profile
        w.bits(16, 0b11_01_10 << 10);
        for _ in 0..96 + 8 + 88 {
            w.bits(1, 1);
        }
        w.numbers(&[0, 1, 1280, 720]);
        w.bits(1, 1).numbers(&[1, 2, 3, 4]).numbers(&[0, 0]);
        w.numbers(&[order_bits - 4])
            .bits(1, 1)
            .numbers(&[4, 1, 2].repeat(4));
        w.numbers(&[0, 3, 0, 3, 1, 1]).bits(1, lists);
        w
    }

    #[test]
    fn a_header_of_hevc_with_all_it_may_have() {
        let small = (1274, 706);
        let rest = |w: &mut Writer, by_others: u64| {
            // samples as they are, then sets of pictures: 2 before, 1 after
            w.bits(3, 0b101).bits(8, 0x77).numbers(&[0, 2]).bits(1, 1);
            w.numbers(&[2]).numbers(&[2, 1]);
            w.numbers(&[0]).bits(1, 1).numbers(&[5]).bits(1, 0);
            w.numbers(&[3]).bits(1, 1).bits(1, by_others);
            w.numbers(&[0, 1, 9]).bits(1, 1);
            // two far ones, of 11 bits each and one more
            w.bits(1, 1)
                .numbers(&[2])
                .bits(12, 0xFFF)
                .bits(12, 0)
                .bits(2, 3);
        };
        let mut w = hevc_sps(11, 0);
        rest(&mut w, 0);
        w.colors(Some(5), true);
        assert_eq!(told(Hevc, &w.unit()), Some((small, BOTH)));
        // tools that are not read: the colors are taken for ours
        let mut w = hevc_sps(11, 0);
        rest(&mut w, 1);
        w.colors(Some(5), true);
        assert_eq!(told(Hevc, &w.unit()), Some((small, Colors::OURS)));
        let mut w = hevc_sps(11, 1);
        rest(&mut w, 0);
        w.colors(Some(5), true);
        assert_eq!(told(Hevc, &w.unit()), Some((small, Colors::OURS)));
    }

    #[test]
    fn numbers_and_their_limit() {
        for v in [0, 1, 2, 6, 7, 254, 255, u32::MAX - 1] {
            let mut w = Writer::default();
            w.numbers(&[v]).bits(9, 0x155);
            let bytes = w.unit();
            // the escapes, which only make it longer here
            let bytes = unescaped(&bytes);
            let mut r = Reader {
                data: &bytes,
                at: 0,
            };
            assert_eq!(r.number(), Some(v));
            assert_eq!(r.bits(9), Some(0x155));
        }
        let mut r = Reader {
            data: &[0, 0, 0, 0, 0x80, 0, 0, 0, 0, 0],
            at: 0,
        };
        assert_eq!(r.number(), None, "32 zeros");
        let mut r = Reader {
            data: &[0xFF; 2],
            at: 0,
        };
        assert_eq!((r.skip(16), r.skip(1)), (Some(()), None));
    }

    #[test]
    fn units_of_a_stream() {
        let all = |data: &[u8]| units(data).map(<[u8]>::to_vec).collect::<Vec<_>>();
        assert_eq!(all(&[0, 0, 1, 5, 0, 0, 1, 6, 7]), [vec![5], vec![6, 7]]);
        // longer start codes, zeros at the end, something before
        let data = [9, 0, 0, 0, 1, 5, 0, 3, 0, 0, 0, 1, 6, 0, 0];
        assert_eq!(all(&data), [vec![5, 0, 3], vec![6]]);
        assert_eq!(all(&[0, 0, 1]), [vec![]]);
        assert!(all(&[]).is_empty() && all(&[1, 2, 3, 4]).is_empty());
        let escaped = [0, 0, 3, 1, 0, 3, 0, 0, 3, 0, 0, 3, 3];
        assert_eq!(unescaped(&escaped), [0, 0, 1, 0, 3, 0, 0, 0, 0, 3]);
    }

    #[test]
    fn a_decoder_starts_at_a_key_frame_with_its_parameters() {
        let sps = hex("6742c032d9002800b5b011000003000100000300320f183248");
        let (pps, sei) = ([0x68, 1], [6, 1]);
        let (key, other) = (slice(H264, true), slice(H264, false));
        let s = start(H264, &stream(&[&[9, 0x10], &sps, &pps, &sei, &key, &key]));
        assert_eq!(s.unwrap().header, stream(&[&sps, &pps]));
        for no in [
            &[&sps[..], &pps, &other][..],
            &[&pps, &key],
            &[&sps, &pps],
            &[],
        ] {
            assert_eq!(start(H264, &stream(no)), None);
        }
        assert_eq!(start(Hevc, &stream(&[&sps, &pps, &key])), None);
    }

    #[test]
    fn each_key_frame_has_its_parameters() {
        for (codec, sets) in [
            (H264, vec![vec![0x67, 1], vec![0x68, 2]]),
            (
                Hevc,
                vec![vec![0x40, 1, 1], vec![0x42, 1, 2], vec![0x44, 1, 3]],
            ),
        ] {
            let sets: Vec<&[u8]> = sets.iter().map(|s| &s[..]).collect();
            let (key, other) = (slice(codec, true), slice(codec, false));
            let mut s = Stream::new(codec);
            let first = stream(&[&sets[..], &[&key]].concat());
            assert_eq!(s.frame(&first), Ok((first.clone(), true)));
            let next = stream(&[&other]);
            assert_eq!(s.frame(&next), Ok((next, false)));
            // this driver does not repeat them
            assert_eq!(s.frame(&stream(&[&key])), Ok((first, true)));
            // others, before a frame that is not a key frame
            let changed = stream(&[sets[0], &other]);
            assert_eq!(s.frame(&changed), Ok((changed, false)));
            let whole = stream(&[sets[0], &key]);
            assert_eq!(s.frame(&stream(&[&key])), Ok((whole, true)));
            assert!(s.frame(&stream(&sets)).is_err() && s.frame(&key).is_err());
        }
        for (first, key) in [(15, None), (16, Some(true)), (21, Some(true)), (22, None)] {
            assert_eq!(is_key(Hevc, &stream(&[&[first << 1, 1]])), key);
        }
        for (first, key) in [(0, Some(false)), (9, Some(false)), (10, None)] {
            assert_eq!(is_key(Hevc, &stream(&[&[first << 1, 1]])), key);
        }
    }

    #[test]
    fn lengths_in_place_of_start_codes_and_back() {
        let sps = [0x67, 1];
        let (key, long) = (slice(H264, true), [&[0x65][..], &[7; 300]].concat());
        let frame = with_lengths(H264, &stream(&[&sps, &[0x68, 2], &key, &long]));
        let expected = [&[0, 0, 0, 3][..], &key, &[0, 0, 1, 45], &long].concat();
        assert_eq!(frame, expected);
        assert_eq!(with_start_codes(&frame), Some(stream(&[&key, &long])));
        assert_eq!(with_start_codes(&frame[..frame.len() - 1]), None);
        assert_eq!(with_start_codes(&frame[..9]), None);
    }

    #[test]
    fn frames_of_a_file() {
        for (codec, delimiter) in [(H264, [9, 0x10]), (Hevc, [35 << 1, 1])] {
            let (key, other) = (slice(codec, true), slice(codec, false));
            let first = stream(&[&delimiter, &key, &key]);
            let second = stream(&[&delimiter, &other]);
            let file = [first.clone(), second.clone()].concat();
            assert_eq!(frames(codec, &file).collect::<Vec<_>>(), [first, second]);
        }
    }
}
