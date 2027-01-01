//! What the reader of MP4 files leaves out: which way up a video of a phone
//! is, and AV1.

/// The content of the boxes named `name`.
fn boxes<'a, 'n>(
    mut data: &'a [u8],
    name: &'n [u8; 4],
) -> impl Iterator<Item = &'a [u8]> + use<'a, 'n> {
    std::iter::from_fn(move || {
        loop {
            let (size, rest) = data.split_first_chunk::<4>()?;
            let (kind, rest) = rest.split_first_chunk::<4>()?;
            let (size, body) = match u32::from_be_bytes(*size) {
                // to the end
                0 => (rest.len(), rest),
                1 => {
                    let (size, rest) = rest.split_first_chunk::<8>()?;
                    let size = usize::try_from(u64::from_be_bytes(*size)).ok()?;
                    (size.checked_sub(16)?, rest)
                }
                n => (usize::try_from(n).ok()?.checked_sub(8)?, rest),
            };
            let (body, after) = body.split_at_checked(size)?;
            data = after;
            if kind == name {
                return Some(body);
            }
        }
    })
}

/// Its first track of pictures.
fn video(file: &[u8]) -> Option<&[u8]> {
    let mut tracks = boxes(file, b"moov").flat_map(|m| boxes(m, b"trak"));
    tracks.find(|t| {
        let mut handlers = boxes(t, b"mdia").flat_map(|m| boxes(m, b"hdlr"));
        handlers.any(|h| h.get(8..12) == Some(b"vide"))
    })
}

/// A table of the first track of pictures.
fn table<'a>(file: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = video(file)?;
    for name in [b"mdia", b"minf", b"stbl", name] {
        at = boxes(at, name).next()?;
    }
    Some(at)
}

/// When the pictures of an MP4 show.
#[derive(Debug, PartialEq)]
pub(super) enum Times {
    /// As its reader says.
    Said,
    /// The time that its reader says, and when the picture shows, in the units
    /// of the track: some frames come before those that show first.
    Listed(Vec<(i64, i64)>),
    /// Told in a way that is not read here.
    Unknown,
}

/// Frames of a video at most: 9 hours at 60 a second.
const MAX_FRAMES: usize = 2_000_000;

/// A number of 4 bytes, `n` numbers into a list.
fn number(list: &[u8], n: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*list.get(4 * n..)?.first_chunk()?))
}

pub(super) fn times(file: &[u8]) -> Times {
    if video(file).is_none() {
        // not an MP4
        return Times::Said;
    }
    if boxes(file, b"moof").next().is_some() {
        return Times::Unknown;
    }
    match table(file, b"ctts") {
        None => Times::Said,
        Some(shifts) => table(file, b"stts")
            .and_then(|lengths| listed(lengths, shifts, MAX_FRAMES))
            .map_or(Times::Unknown, Times::Listed),
    }
}

/// How many frames, and their number, for each line of a table.
fn runs(list: &[u8]) -> Option<impl Iterator<Item = Option<(usize, u32)>>> {
    let lines = 1..=number(list, 1)? as usize;
    Some(lines.map(|i| Some((number(list, 2 * i)? as usize, number(list, 2 * i + 1)?))))
}

/// From how long each frame lasts, and how much later than that it shows; both
/// for as many frames at once as they say. `None` for more than `most`.
fn listed(lengths: &[u8], shifts: &[u8], most: usize) -> Option<Vec<(i64, i64)>> {
    let mut out = Vec::new();
    let mut at = 0i64;
    for run in runs(lengths)? {
        let (count, length) = run?;
        for _ in 0..count {
            if out.len() == most {
                return None;
            }
            out.push((at, at));
            at += i64::from(length);
        }
    }
    let mut n = 0;
    for run in runs(shifts)? {
        let (count, shift) = run?;
        for (_, shown) in out.iter_mut().skip(n).take(count) {
            // below zero in some files
            *shown += i64::from(shift as i32);
        }
        n = n.saturating_add(count);
    }
    // the first one shows at once
    let first = out.iter().map(|(_, shown)| *shown).min()?;
    out.iter_mut().for_each(|(_, shown)| *shown -= first);
    Some(out)
}

/// What an MP4 says of its video.
#[derive(Debug, PartialEq)]
pub(super) struct Entry<'a> {
    pub size: (u32, u32),
    pub config: &'a [u8],
}

fn entry<'a>(file: &'a [u8], names: &[&[u8; 4]], config: &[u8; 4]) -> Option<Entry<'a>> {
    let entries = table(file, b"stsd")?.get(8..)?;
    let entry = names.iter().find_map(|name| boxes(entries, name).next())?;
    let side = |at| Some(u16::from_be_bytes(*entry.get(at..)?.first_chunk()?).into());
    Some(Entry {
        size: (side(24)?, side(26)?),
        config: boxes(entry.get(78..)?, config).next()?,
    })
}

/// If it is in AV1, which its reader does not know.
pub(super) fn av1(file: &[u8]) -> Option<Entry<'_>> {
    entry(file, &[b"av01"], b"av1C")
}

/// If it is in HEVC, whose settings its reader refuses when they are long.
pub(super) fn hevc(file: &[u8]) -> Option<Entry<'_>> {
    entry(file, &[b"hvc1", b"hev1"], b"hvcC")
}

/// Where the kind of these settings is, in the file they are from.
pub(super) fn kind_of(config: &[u8], file: &[u8]) -> Option<usize> {
    config.as_ptr().addr().checked_sub(file.as_ptr().addr() + 4)
}

/// By how many degrees to turn the pictures of an MP4, clockwise.
pub(super) fn rotation(file: &[u8]) -> u16 {
    let header = video(file).and_then(|t| boxes(t, b"tkhd").next());
    let matrix = header.and_then(|h| {
        // its times take 4 bytes each, or 8
        let at = if *h.first()? == 1 { 52 } else { 40 };
        let number = |i: usize| {
            let four = h.get(at + 4 * i..)?.first_chunk::<4>()?;
            Some(i32::from_be_bytes(*four).signum())
        };
        Some([number(0)?, number(1)?, number(3)?, number(4)?])
    });
    match matrix {
        Some([0, 1, -1, 0]) => 90,
        Some([-1, 0, 0, -1]) => 180,
        Some([0, -1, 1, 0]) => 270,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32 + 8).to_be_bytes();
        [&size, &name[..], body].concat()
    }

    fn held(version: u8, matrix: [i32; 4]) -> Vec<u8> {
        let mut head = vec![0; if version == 1 { 52 } else { 40 }];
        head[0] = version;
        for n in [matrix[0], matrix[1], 0, matrix[2], matrix[3]] {
            head.extend_from_slice(&(n * 65536).to_be_bytes());
        }
        let hdlr = |kind: &[u8; 4]| made(b"mdia", &made(b"hdlr", &[&[0; 8], &kind[..]].concat()));
        let sound = made(b"trak", &hdlr(b"soun"));
        let video = made(b"trak", &[made(b"tkhd", &head), hdlr(b"vide")].concat());
        let moov = made(b"moov", &[sound, video].concat());
        [made(b"ftyp", b"isom"), moov].concat()
    }

    #[test]
    fn a_video_says_how_it_was_held() {
        for (matrix, turned) in [
            ([1, 0, 0, 1], 0),
            ([0, 1, -1, 0], 90),
            ([-1, 0, 0, -1], 180),
            ([0, -1, 1, 0], 270),
        ] {
            assert_eq!(rotation(&held(0, matrix)), turned);
            assert_eq!(rotation(&held(1, matrix)), turned);
        }
    }

    #[test]
    fn a_video_that_its_reader_does_not_know_is_known() {
        let film = |name, config| {
            let mut entry = vec![0; 78];
            (entry[24], entry[25], entry[27]) = (1, 2, 5);
            entry.extend(made(b"colr", b"nclx"));
            entry.extend(made(config, b"set"));
            let stsd = made(b"stsd", &[&[0; 8], &made(name, &entry)[..]].concat());
            let stbl = made(b"minf", &made(b"stbl", &stsd));
            let hdlr = made(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
            made(
                b"moov",
                &made(b"trak", &made(b"mdia", &[hdlr, stbl].concat())),
            )
        };
        let (size, config) = ((258, 5), &b"set"[..]);
        for (name, kind, is_av1) in [
            (b"av01", b"av1C", true),
            (b"hvc1", b"hvcC", false),
            (b"hev1", b"hvcC", false),
        ] {
            let whole = film(name, kind);
            let (right, other) = match is_av1 {
                true => (av1(&whole), hevc(&whole)),
                false => (hevc(&whole), av1(&whole)),
            };
            assert_eq!((&right, other), (&Some(Entry { size, config }), None));
            let at = kind_of(right.unwrap().config, &whole).unwrap();
            assert_eq!(&whole[at..at + 4], kind);
            for n in 0..whole.len() {
                assert_eq!((av1(&whole[..n]), hevc(&whole[..n])), (None, None), "{n}");
            }
        }
        assert_eq!(av1(&held(0, [1, 0, 0, 1])), None);
    }

    /// A film of six frames, two of which show after the one that follows.
    fn film(stts: &[u32], ctts: Option<&[u32]>) -> Vec<u8> {
        let list = |name, numbers: &[u32]| {
            let all = [&[0, numbers.len() as u32 / 2], numbers].concat();
            made(
                name,
                &all.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<_>>(),
            )
        };
        let mut tables = list(b"stts", stts);
        tables.extend(ctts.map(|c| list(b"ctts", c)).unwrap_or_default());
        let stbl = made(b"minf", &made(b"stbl", &tables));
        let hdlr = made(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
        made(
            b"moov",
            &made(b"trak", &made(b"mdia", &[hdlr, stbl].concat())),
        )
    }

    #[test]
    fn the_times_of_frames_made_from_later_ones() {
        // I P B B, then two longer ones
        let shifts = [1, 10, 1, 30, 2, 0, 2, 10];
        let whole = film(&[4, 10, 2, 20], Some(&shifts));
        let shown = [(0, 0), (10, 30), (20, 10), (30, 20), (40, 40), (60, 60)];
        assert_eq!(times(&whole), Times::Listed(shown.to_vec()));
        // the same, told with times before the frame's own
        let shifts = [1, 0, 1, 20, 2, -10i32 as u32, 2, 0];
        let same = film(&[4, 10, 2, 20], Some(&shifts));
        assert_eq!(times(&same), Times::Listed(shown.to_vec()));
        for n in 0..whole.len() {
            assert!(!matches!(times(&whole[..n]), Times::Listed(_)), "{n}");
        }
        let all = |lines: &[u32]| {
            lines
                .iter()
                .flat_map(|n| n.to_be_bytes())
                .collect::<Vec<_>>()
        };
        let (lengths, shifts) = (all(&[0, 2, 4, 10, 2, 20]), all(&[0, 1, 6, 0]));
        let frames = |most| listed(&lengths, &shifts, most).map(|l| l.len());
        assert_eq!([frames(5), frames(6), frames(7)], [None, Some(6), Some(6)]);
        assert_eq!(times(&film(&[6, 10], None)), Times::Said);
        assert_eq!(times(b"no MP4"), Times::Said);
        assert_eq!(times(&film(&[u32::MAX, 1], Some(&[1, 1]))), Times::Unknown);
        assert_eq!(times(&film(&[], Some(&[1, 1]))), Times::Unknown);
        let parts = [&whole[..], &made(b"moof", b"")].concat();
        assert_eq!(times(&parts), Times::Unknown);
    }

    #[test]
    fn what_is_cut_or_no_video_is_not_turned() {
        let whole = held(0, [0, 1, -1, 0]);
        for n in 0..whole.len() {
            assert_eq!(rotation(&whole[..n]), 0, "{n}");
        }
        // a size on 8 bytes, one up to the end, and one that cannot be
        let moov = &whole[12..];
        let mut long = 1u32.to_be_bytes().to_vec();
        long.extend_from_slice(b"moov");
        long.extend_from_slice(&(moov.len() as u64 + 8).to_be_bytes());
        long.extend_from_slice(&moov[8..]);
        assert_eq!(rotation(&long), 90);
        long[..4].fill(0);
        assert_eq!(rotation(&[&[0; 4], &moov[4..]].concat()), 90);
        assert_eq!(rotation(&[&[0, 0, 0, 3], &moov[4..]].concat()), 0);
    }
}
