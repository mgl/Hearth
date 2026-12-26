//! What the drivers' frames lack for ours: AV1 leaves to the application what
//! the colors are, and some drivers write the sequence header once. And what
//! has to be known of a video before a driver decodes it.
//!
//! Section numbers are those of the AV1 specification.

use crate::picture::Colors;

const SEQUENCE_HEADER: u8 = 1;
const TEMPORAL_DELIMITER: u8 = 2;
const FRAME_HEADER: u8 = 3;
const FRAME: u8 = 6;

/// The frames of an encoder, in order.
#[derive(Default)]
pub struct Stream {
    /// The last sequence header.
    header: Option<Vec<u8>>,
}

impl Stream {
    /// A frame as others get it, and whether it is a key frame: it then
    /// starts with a sequence header, which tells the colors.
    pub fn frame(&mut self, data: &[u8]) -> Result<(Vec<u8>, bool), String> {
        let torn = || "AV1 encoder: the driver made a frame that is not sound".to_string();
        let (mut out, mut key, mut frame) = (Vec::with_capacity(data.len() + 32), false, false);
        let mut left = data;
        while !left.is_empty() {
            let (kind, body, whole, rest) = unit(left).ok_or_else(torn)?;
            left = rest;
            match kind {
                TEMPORAL_DELIMITER => {}
                // one goes in front of each key frame, below
                SEQUENCE_HEADER => self.header = Some(with_colors(body).ok_or_else(torn)?),
                _ => {
                    if !frame && matches!(kind, FRAME_HEADER | FRAME) {
                        frame = true;
                        key = is_key(body).ok_or_else(torn)?;
                        if key {
                            let header = self.header.as_ref().ok_or_else(torn)?;
                            out.extend(unit_header(SEQUENCE_HEADER, header.len()));
                            out.extend(header);
                        }
                    }
                    out.extend(whole);
                }
            }
        }
        if !frame {
            return Err(torn());
        }
        let mut whole = unit_header(TEMPORAL_DELIMITER, 0);
        whole.append(&mut out);
        Ok((whole, key))
    }
}

/// Type, content, all of it, and what follows.
type Unit<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

/// The first unit (5.3).
fn unit(data: &[u8]) -> Option<Unit<'_>> {
    let (first, mut left) = data.split_first()?;
    if first & 4 != 0 {
        left = left.get(1..)?; // the extension
    }
    let mut len = left.len();
    if first & 2 != 0 {
        let used;
        (used, len) = length(left)?;
        left = &left[used..];
    }
    let (body, rest) = left.split_at_checked(len)?;
    let whole = &data[..data.len() - rest.len()];
    Some((first >> 3 & 15, body, whole, rest))
}

/// A number at the start of `data` (4.10.5), and how many bytes it takes: at
/// most 4, since more would be 256 MB.
fn length(data: &[u8]) -> Option<(usize, usize)> {
    let end = data.iter().take(4).position(|b| b & 0x80 == 0)?;
    let bytes = data[..=end].iter().rev();
    let len = bytes.fold(0, |len, b| len * 0x80 + usize::from(b & 0x7F));
    Some((end + 1, len))
}

fn unit_header(kind: u8, len: usize) -> Vec<u8> {
    let mut out = vec![(kind << 3) + 2];
    // 7 bits per byte, and whether more follow
    let bytes = (usize::BITS - len.leading_zeros()).div_ceil(7).max(1);
    for i in 0..bytes {
        let more = u8::from(i + 1 < bytes);
        out.push((len >> (7 * i) & 0x7F) as u8 + more * 0x80);
    }
    out
}

/// Of a frame header (5.9.2): a new picture, which is a key frame.
fn is_key(body: &[u8]) -> Option<bool> {
    let first = *body.first()?;
    let (existing, kind) = (first >> 7, first >> 5 & 3);
    Some(existing == 0 && kind == 0)
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn bit(&mut self) -> Option<bool> {
        let byte = self.data.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit == 1)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| Some(v * 2 + self.bit()? as u32))
    }
}

/// What a sequence header says of its video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    pub width: u32,
    pub height: u32,
    pub colors: Colors,
    /// What it needs of a decoder, as `seq_level_idx` and `seq_tier` say it.
    pub level: u8,
    pub tier: bool,
    /// The whole header.
    pub header: Vec<u8>,
}

/// Of a key frame that comes with its sequence header, from which a decoder
/// can start; `None` for the others, and for what is not 8 bit 4:2:0.
pub fn start(frame: &[u8]) -> Option<Sequence> {
    let (mut found, mut left) = (None, frame);
    while !left.is_empty() {
        let (kind, body, _, rest) = unit(left)?;
        left = rest;
        match kind {
            SEQUENCE_HEADER => found = Some(sequence(body)?),
            FRAME_HEADER | FRAME => return found.filter(|_| is_key(body) == Some(true)),
            _ => {}
        }
    }
    None
}

fn sequence(body: &[u8]) -> Option<Sequence> {
    let Layout {
        width,
        height,
        level,
        tier,
        colors_at,
    } = layout(body)?;
    let mut r = Reader {
        data: body,
        at: colors_at,
    };
    let mut bt601 = false;
    if r.bit()? {
        r.bits(16)?; // primaries and transfer
        bt601 = matches!(r.bits(8)?, 5 | 6);
    }
    let full = r.bit()?;
    Some(Sequence {
        width,
        height,
        colors: Colors { bt601, full },
        level,
        tier,
        header: [&unit_header(SEQUENCE_HEADER, body.len()), body].concat(),
    })
}

/// What a sequence header (5.5) says up to its colors.
struct Layout {
    width: u32,
    height: u32,
    level: u8,
    tier: bool,
    /// Where it tells the colors: its `color_description_present_flag`.
    colors_at: usize,
}

/// `None` if it is not one of 8 bit 4:2:0.
fn layout(body: &[u8]) -> Option<Layout> {
    let mut r = Reader { data: body, at: 0 };
    let profile = r.bits(3)?;
    r.bit()?; // still_picture
    let reduced = r.bit()?;
    // of the first operating point, the whole video
    let mut needs = None;
    if reduced {
        needs = Some((r.bits(5)?, false));
    } else {
        let mut delay_bits = None;
        if r.bit()? {
            r.bits(32)?;
            r.bits(32)?;
            if r.bit()? {
                // a number of as many bits as there are zeros before it
                let mut zeros = 0;
                while !r.bit()? {
                    zeros += 1;
                }
                r.bits(zeros)?;
            }
            if r.bit()? {
                delay_bits = Some(r.bits(5)? + 1);
                r.bits(32)?;
                r.bits(10)?;
            }
        }
        let display_delay = r.bit()?;
        for _ in 0..=r.bits(5)? {
            r.bits(12)?;
            let level = r.bits(5)?;
            let tier = level > 7 && r.bit()?;
            needs.get_or_insert((level, tier));
            if let Some(n) = delay_bits
                && r.bit()?
            {
                r.bits(n)?;
                r.bits(n)?;
                r.bit()?;
            }
            if display_delay && r.bit()? {
                r.bits(4)?;
            }
        }
    }
    let (w, h) = (r.bits(4)? + 1, r.bits(4)? + 1);
    let (width, height) = (r.bits(w)? + 1, r.bits(h)? + 1);
    if !reduced && r.bit()? {
        r.bits(7)?;
    }
    r.bits(3)?;
    if !reduced {
        r.bits(4)?;
        let order_hint = r.bit()?;
        if order_hint {
            r.bits(2)?;
        }
        // screen content tools, then whole vectors: a bit each if not up to
        // the frames, which the bit before tells
        let screen_tools = r.bit()? || r.bit()?;
        if screen_tools && !r.bit()? {
            r.bit()?;
        }
        if order_hint {
            r.bits(3)?;
        }
    }
    r.bits(3)?;
    let (deep, grey) = (r.bit()?, r.bit()?);
    let (level, tier) = needs?;
    (profile == 0 && !deep && !grey).then_some(Layout {
        width,
        height,
        level: level as u8,
        tier,
        colors_at: r.at,
    })
}

/// The same sequence header, saying that the colors are those of
/// [`crate::picture`]: BT.709, from 16 to 235.
fn with_colors(body: &[u8]) -> Option<Vec<u8>> {
    let at = layout(body)?.colors_at;
    let mut r = Reader { data: body, at };
    if r.bit()? {
        r.bits(24)?;
    }
    r.bit()?; // the range
    // what follows, up to the bit that ends it
    let last = body.iter().rposition(|b| *b != 0)?;
    let end = last * 8 + 8 - body[last].trailing_zeros() as usize;
    let rest = end.checked_sub(r.at)?;
    let mut bits: Vec<bool> = Vec::new();
    let mut before = Reader { data: body, at: 0 };
    for _ in 0..at {
        bits.push(before.bit()?);
    }
    bits.push(true);
    for _ in 0..3 {
        bits.extend([false, false, false, false, false, false, false, true]);
    }
    bits.push(false);
    for _ in 0..rest {
        bits.push(r.bit()?);
    }
    let byte = |bits: &[bool]| (0..8).fold(0, |b, i| b * 2 + bits.get(i).is_some_and(|b| *b) as u8);
    Some(bits.chunks(8).map(byte).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_takes_up_to_four_bytes() {
        for (len, bytes) in [
            (0, &[0][..]),
            (0x7F, &[0x7F]),
            (0x80, &[0x80, 1]),
            (300, &[0xAC, 2]),
            (0x0FFF_FFFF, &[0xFF, 0xFF, 0xFF, 0x7F]),
        ] {
            let more = [bytes, &[9]].concat();
            assert_eq!(length(&more), Some((bytes.len(), len)));
            assert_eq!(unit_header(0, len), [&[2], bytes].concat());
            assert_eq!(length(&bytes[..bytes.len() - 1]), None);
        }
        assert_eq!(length(&[0x80, 0x80, 0x80, 0x80, 1]), None);
    }

    #[test]
    fn only_a_frame_says_whether_it_is_a_key_frame() {
        // what goes with a picture (metadata), then one that is no key frame
        let of = |kind, body| [unit_header(kind, 1), vec![body]].concat();
        let data = [of(5, 0), of(FRAME, 0b0010_0000)].concat();
        let made = Stream::default().frame(&data);
        let whole = [unit_header(TEMPORAL_DELIMITER, 0), data].concat();
        assert_eq!(made, Ok((whole, false)));
        assert!(Stream::default().frame(&of(5, 0)).is_err(), "no frame");
    }

    fn hex(s: &str) -> Vec<u8> {
        let digits = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap();
        (0..s.len()).step_by(2).map(digits).collect()
    }

    /// 1280 × 720, as VA-API drivers take it, without the colors.
    const PLAIN: &str = "0000002d4cffb3c021d004";

    #[test]
    fn a_sequence_header_tells_our_colors() {
        let plain = hex(PLAIN);
        let at = layout(&plain).unwrap().colors_at;
        // the last bits: colors, range, 2 of position, 2 flags, the end
        assert_eq!(plain[at / 8] >> (7 - at % 8) & 1, 0);
        let told = with_colors(&plain).unwrap();
        assert_eq!(told.len(), plain.len() + 3);
        let mut r = Reader { data: &told, at };
        assert_eq!(r.bits(26), Some(1 << 25 | 0x010101 << 1));
        assert_eq!(with_colors(&told), Some(told.clone()), "told already");
        // other colors, from 0 to 255: ours are still ours
        let mut other = told.clone();
        for bit in at + 1..at + 26 {
            other[bit / 8] |= 1 << (7 - bit % 8);
        }
        assert_eq!(with_colors(&other), Some(told));
        for len in 0..plain.len() - 1 {
            assert_eq!(with_colors(&plain[..len]), None, "{len}");
        }
    }

    /// Numbers, each in so many bits.
    fn written(numbers: &[(u32, u64)]) -> (Vec<u8>, usize) {
        let bits: Vec<_> = (numbers.iter())
            .flat_map(|(n, v)| (0..*n).rev().map(move |i| (v >> i & 1) as u8))
            .collect();
        let byte = |b: &[u8]| (0..8).fold(0, |v, i| v * 2 + b.get(i).unwrap_or(&1));
        (bits.chunks(8).map(byte).collect(), bits.len())
    }

    #[test]
    fn every_part_of_a_sequence_header_is_skipped() {
        const MANY: u64 = u32::MAX as u64;
        let size = [(4, 10), (4, 9), (11, 1919), (10, 1023), (1, 0), (3, 0)];
        let end = [(3, 7), (1, 0), (1, 0)];
        // no order hint, no tools for screens, then with both
        let short = [(4, 0), (1, 0), (1, 0), (1, 0)];
        let long = [(4, 15), (1, 1), (2, 3), (1, 1), (1, 0), (1, 0), (3, 7)];
        let named = [(4, 0), (1, 0), (1, 0), (1, 1), (1, 1)];
        for (level, tier) in [(7, None), (8, Some(1)), (9, Some(0)), (13, Some(1))] {
            let needs = |all: &mut Vec<(u32, u64)>| {
                all.extend([(12, 0xFFF), (5, level)]);
                all.extend(tier.map(|t| (1, t)));
            };
            // when each picture is due: at a steady pace, with what a decoder
            // keeps, for two operating points; the second has no such numbers
            let mut timed = vec![(3, 0), (1, 0), (1, 0), (1, 1), (32, MANY), (32, MANY)];
            timed.extend([(1, 1), (3, 0), (1, 1), (3, 0)]);
            timed.extend([(1, 1), (5, 6), (32, MANY), (10, 0x3FF), (1, 1), (5, 1)]);
            needs(&mut timed);
            timed.extend([(1, 1), (7, 0), (7, 0), (1, 0), (1, 1), (4, 0)]);
            timed.extend([(12, 0), (5, 1), (1, 0), (1, 0)]);
            let mut plain = vec![(3, 0), (1, 0), (1, 0), (1, 0), (1, 0), (5, 0)];
            needs(&mut plain);
            for start in [&timed, &plain] {
                for tools in [&short[..], &long, &named] {
                    let (body, at) = written(&[start, &size[..], tools, &end].concat());
                    let seen = layout(&body).unwrap();
                    assert_eq!((seen.width, seen.height), (1920, 1024));
                    assert_eq!((seen.level, seen.tier), (level as u8, tier == Some(1)));
                    assert_eq!(seen.colors_at, at);
                }
            }
        }
        // that of a still picture
        let reduced = [(3, 0), (1, 1), (1, 1), (5, 8)];
        let size = [(4, 10), (4, 9), (11, 1919), (10, 1023), (3, 0)];
        let (body, at) = written(&[&reduced[..], &size, &end].concat());
        let seen = layout(&body).unwrap();
        assert_eq!((seen.width, seen.height, seen.level), (1920, 1024, 8));
        assert_eq!((seen.tier, seen.colors_at), (false, at));
    }

    #[test]
    fn only_8_bit_colors_in_420() {
        let plain = hex(PLAIN);
        let at = layout(&plain).unwrap().colors_at;
        for bit in [at - 2, at - 1] {
            let mut other = plain.clone();
            other[bit / 8] |= 1 << (7 - bit % 8);
            assert_eq!(with_colors(&other), None);
        }
        let mut other = plain;
        other[0] |= 1 << 5;
        assert_eq!(with_colors(&other), None, "profile 1");
    }

    #[test]
    fn a_decoder_starts_at_a_key_frame_with_its_header() {
        let told = with_colors(&hex(PLAIN)).unwrap();
        let header = |body: &[u8]| [unit_header(SEQUENCE_HEADER, body.len()), body.into()].concat();
        let key = [unit_header(FRAME, 2), vec![0x10, 1]].concat();
        let inter = [unit_header(FRAME, 2), vec![0x30, 1]].concat();
        let plain = header(&hex(PLAIN));
        let begin = unit_header(TEMPORAL_DELIMITER, 0);
        for h in [&plain, &header(&told)] {
            let expected = Sequence {
                width: 1280,
                height: 720,
                colors: Colors::OURS,
                level: 5,
                tier: false,
                header: h.clone(),
            };
            assert_eq!(start(&[&begin[..], h, &key].concat()), Some(expected));
        }
        for no in [&[&plain[..], &inter].concat(), &key, &plain, &plain[..5]] {
            assert_eq!(start(no), None);
        }
        // as cameras in a browser may be: BT.601, from 0 to 255
        let at = layout(&told).unwrap().colors_at;
        for (matrix, bt601) in [(1, false), (4, false), (5, true), (6, true)] {
            let mut other = told.clone();
            let bits = (0..8).map(|i| matrix >> (7 - i) & 1).chain([1]);
            for (bit, value) in (at + 17..).zip(bits) {
                other[bit / 8] &= !(1 << (7 - bit % 8));
                other[bit / 8] |= value << (7 - bit % 8);
            }
            let colors = Colors { bt601, full: true };
            let seen = start(&[header(&other), key.clone()].concat());
            assert_eq!(seen.map(|s| s.colors), Some(colors), "{matrix}");
        }
    }

    #[test]
    fn units_with_and_without_a_size() {
        let long = [unit_header(FRAME, 300), vec![7; 300], vec![1]].concat();
        let (kind, body, whole, rest) = unit(&long).unwrap();
        assert_eq!((kind, body.len(), whole.len()), (FRAME, 300, 303));
        assert_eq!(rest, [1]);
        // one with an extension, up to the end
        let (kind, body, ..) = unit(&[FRAME << 3 | 4, 0, 9, 9]).unwrap();
        assert_eq!((kind, body), (FRAME, &[9, 9][..]));
        for torn in [&long[..302], &[], &[FRAME << 3 | 4], &[2 | 8]] {
            assert!(unit(torn).is_none());
        }
        assert!(unit(&[2, 0xFF, 0xFF, 0xFF, 0xFF, 0]).is_none());
        assert_eq!(unit(&[2, 0x80, 0x80, 0x80, 0]).unwrap().1, []);
    }

    #[test]
    fn each_key_frame_has_the_header_and_no_other() {
        let header = [unit_header(SEQUENCE_HEADER, 11), hex(PLAIN)].concat();
        let told = with_colors(&hex(PLAIN)).unwrap();
        let told = [unit_header(SEQUENCE_HEADER, told.len()), told].concat();
        let start = unit_header(TEMPORAL_DELIMITER, 0);
        let key = [unit_header(FRAME, 2), vec![0x10, 1]].concat();
        let inter = [unit_header(FRAME, 2), vec![0x30, 1]].concat();
        let again = [unit_header(FRAME_HEADER, 1), vec![0x80]].concat();
        let mut s = Stream::default();
        assert!(s.frame(&key).is_err(), "nothing tells how to read it");
        let whole = [start.clone(), told, key.clone()].concat();
        let first = [start.clone(), header.clone(), key.clone()].concat();
        assert_eq!(s.frame(&first), Ok((whole.clone(), true)));
        for (frame, is_key) in [(&inter, false), (&again, false)] {
            let expected = [start.clone(), frame.clone()].concat();
            assert_eq!(s.frame(frame), Ok((expected, is_key)));
        }
        // the header is not repeated by this driver
        assert_eq!(s.frame(&key), Ok((whole, true)));
        // tiles that follow their header
        let tiles = [again.clone(), unit_header(4, 1), vec![5]].concat();
        let expected = [start, tiles.clone()].concat();
        assert_eq!(s.frame(&tiles), Ok((expected, false)));
        for torn in [&[][..], &header, &key[..3], &[2 | FRAME << 3, 0]] {
            assert!(s.frame(torn).is_err());
        }
    }
}
