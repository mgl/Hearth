//! Photos to send: without the place and the other information that cameras
//! and apps hide in them, and no larger than what a screen shows.
//!
//! What stays of a file is what drawing it takes, listed below; anything else
//! goes, known or not.

use crate::api::MAX_IN_MEMORY;
use crate::picture::{SOURCE_SIDE, read};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageEncoder, ImageResult};
use imagesize::ImageType;

/// Pixels on the longest side of a photo made smaller.
const SIDE: u32 = 2560;
/// Files up to this size keep their pixels.
const LIGHT: usize = 1 << 20;
const QUALITY: u8 = 85;
/// The largest color profile that stays, in bytes. Those of cameras, phones
/// and screens take a few hundred to a few thousand; anything fits in one.
const COLORS: usize = 8192;

/// What sending a file does to it, unless the original was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Nothing: it is no photo, or has nothing to lose.
    Same,
    /// It loses what it hides, or some of its size.
    Changes,
    /// Nothing, though it may hide where it was taken: we cannot write this
    /// kind of photo, nor videos.
    Kept,
}

/// What becomes of a file of `size` bytes that starts with `head`.
pub fn look(head: &[u8], size: u64) -> Look {
    if is_foreign(head) {
        return Look::Kept;
    }
    let Some(bare) = strip(head) else {
        return Look::Same;
    };
    if size > MAX_IN_MEMORY {
        return Look::Kept;
    }
    match bare.hid || bare.is_large(size as usize) {
        true => Look::Changes,
        false => Look::Same,
    }
}

/// Whether [`lighten`] has something to do with a file that starts so.
pub(crate) fn is_photo(head: &[u8]) -> bool {
    kind(head).is_some()
}

/// A photo to send in place of this one, and its name. `None` if it is
/// damaged, and hides something. It takes a moment.
pub(crate) fn lighten(name: String, data: Vec<u8>) -> Option<(String, Vec<u8>)> {
    let Some(bare) = strip(&data) else {
        return Some((name, data));
    };
    let turned = orientation(&data).is_some_and(|o| o != Orientation::NoTransforms);
    // the way up was in what is gone: it has to be drawn again
    if (turned && !bare.moves) || bare.is_large(data.len()) {
        let worth = |new: &[u8]| turned || is_worth(new.len(), bare.data.len());
        if let Some((data, end)) = redraw(&data).filter(|(new, _)| worth(new)) {
            return Some((renamed(name, end), data));
        }
    }
    // one that is damaged may be more than we understood of it
    if !bare.whole && !bare.hid {
        return Some((name, data));
    }
    let same = size_of(&data).is_none_or(|size| size_of(&bare.data) == Some(size));
    (bare.whole && same).then_some((name, bare.data))
}

/// Whether a photo of `new` bytes is worth the pixels that it lost.
fn is_worth(new: usize, old: usize) -> bool {
    new < old / 4 * 3
}

fn size_of(data: &[u8]) -> Option<(usize, usize)> {
    let s = imagesize::blob_size(data).ok()?;
    Some((s.width, s.height))
}

fn orientation(data: &[u8]) -> Option<Orientation> {
    let reader = image::ImageReader::new(std::io::Cursor::new(data));
    let mut decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    image::ImageDecoder::orientation(&mut decoder).ok()
}

/// `name` with this extension.
fn renamed(name: String, end: &str) -> String {
    let (stem, was) = name.rsplit_once('.').unwrap_or((&name, ""));
    let was = was.to_ascii_lowercase();
    if was == end || (was == "jpeg" && end == "jpg") {
        return name;
    }
    format!("{stem}.{end}")
}

/// The same photo in at most [`SIDE`] pixels, the right way up, and the
/// extension of its kind.
fn redraw(data: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    let (mut image, colors) = read(data).ok()?;
    let longest = image.width().max(image.height());
    if longest != longest.min(SIDE) {
        image = image.resize(SIDE, SIDE, FilterType::CatmullRom);
    }
    // this one is for colors that are red, green and blue
    let colors = colors.filter(|c| c.get(16..20) == Some(b"RGB ") && c.len() <= COLORS);
    let clear = image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p.0[3] < u8::MAX);
    let mut out = Vec::new();
    let end = match clear {
        true => {
            let image = DynamicImage::from(image.to_rgba8());
            encode(&image, PngEncoder::new(&mut out), colors).ok()?;
            "png"
        }
        false => {
            let image = DynamicImage::from(image.to_rgb8());
            let encoder = JpegEncoder::new_with_quality(&mut out, QUALITY);
            encode(&image, encoder, colors).ok()?;
            "jpg"
        }
    };
    Some((out, end))
}

fn encode(
    image: &DynamicImage,
    mut encoder: impl ImageEncoder,
    colors: Option<Vec<u8>>,
) -> ImageResult<()> {
    if let Some(colors) = colors {
        // one that cannot be written leaves the colors of most screens
        let _ = encoder.set_icc_profile(colors);
    }
    image.write_with_encoder(encoder)
}

/// Files that hide as much as the photos we read, and that we cannot clean:
/// HEIC, AVIF, JPEG XL, TIFF with the raw files of cameras, and videos.
fn is_foreign(head: &[u8]) -> bool {
    let box_of = |at| head.get(at..at + 4).unwrap_or_default();
    match box_of(4) {
        // MP4, QuickTime, HEIC and AVIF, but not what only holds sound
        b"ftyp" => return !matches!(box_of(8), b"M4A " | b"M4B " | b"M4P "),
        // QuickTime, from before it said its name
        b"moov" | b"mdat" | b"wide" => return true,
        _ => {}
    }
    (head.starts_with(b"RIFF") && box_of(8) == b"AVI ")
        || [
            &b"II*\0"[..],
            b"MM\0*",
            b"\xff\x0a",
            b"\0\0\0\x0cJXL \r\n\x87\n",
            // Matroska and WebM
            b"\x1a\x45\xdf\xa3",
        ]
        .iter()
        .any(|magic| head.starts_with(magic))
}

/// The kinds that [`strip`] knows.
fn kind(head: &[u8]) -> Option<ImageType> {
    let kind = imagesize::image_type(head).ok()?;
    use ImageType::{Bmp, Gif, Jpeg, Png, Webp};
    matches!(kind, Jpeg | Png | Webp | Bmp | Gif).then_some(kind)
}

/// A photo without what it hid.
struct Bare {
    data: Vec<u8>,
    kind: ImageType,
    /// Whether it hid something.
    hid: bool,
    /// Whether it is an animation: drawn again, it would stay still.
    moves: bool,
    /// Whether it was read to its end.
    whole: bool,
}

impl Bare {
    /// Whether drawing the photo again, from a file of `size` bytes, should
    /// spare some.
    fn is_large(&self, size: usize) -> bool {
        let side = size_of(&self.data).map_or(0, |(w, h)| w.max(h));
        let packed = matches!(self.kind, ImageType::Jpeg | ImageType::Webp);
        size > LIGHT
            && !self.moves
            && side <= SOURCE_SIDE as usize
            && (!packed || side > SIDE as usize)
    }
}

/// `None` if this is not a photo. Of one that is cut, what is there.
fn strip(data: &[u8]) -> Option<Bare> {
    let kind = kind(data)?;
    let mut bare = Bare {
        data: Vec::with_capacity(data.len()),
        kind,
        hid: false,
        moves: false,
        whole: false,
    };
    let read = match kind {
        ImageType::Jpeg => bare.jpeg(data),
        ImageType::Png => bare.png(data),
        ImageType::Webp => bare.webp(data),
        ImageType::Gif => bare.gif(data),
        // a BMP: no part of it is made for more than its pixels
        _ => {
            bare.data.extend(data);
            Some(())
        }
    };
    bare.whole = read.is_some();
    Some(bare)
}

impl Bare {
    fn jpeg(&mut self, data: &[u8]) -> Option<()> {
        self.data.extend(&data[..2]);
        let mut rest = &data[2..];
        loop {
            // to the next marker: 0xff, any number of times, then its kind
            rest = &rest[rest.iter().position(|b| *b == 0xff)?..];
            rest = &rest[rest.iter().position(|b| *b != 0xff)?..];
            let marker = *rest.split_off_first()?;
            match marker {
                0xd9 => {
                    self.data.extend([0xff, marker]);
                    // phones put a video there, or a second picture
                    self.hid |= !rest.is_empty();
                    return Some(());
                }
                // these stand alone, and mean nothing out of a scan
                0x00 | 0x01 | 0xd0..=0xd8 => continue,
                _ => {}
            }
            let len = u16::from_be_bytes(*rest.first_chunk()?);
            let part = rest.split_off(..usize::from(len))?;
            let body = part.get(2..)?;
            match marker {
                // how to draw it, and Adobe's note on its colors
                0xc0..=0xdf => self.jpeg_part(marker, body),
                0xe2 if is_colors(body) => self.jpeg_part(marker, body),
                0xee if body.starts_with(b"Adobe") => self.jpeg_part(marker, body),
                // its thumbnail, at the end, may show what was cut out
                0xe0 if body.starts_with(b"JFIF\0") && body.len() >= 14 => {
                    self.hid |= body.len() > 14;
                    self.jpeg_part(marker, &[&body[..12], &[0, 0]].concat());
                }
                _ => self.hid = true,
            }
            if marker == 0xda {
                let ends = |w: &[u8]| w[0] == 0xff && !matches!(w[1], 0 | 0xd0..=0xd7 | 0xff);
                let len = rest.windows(2).position(ends).unwrap_or(rest.len());
                self.data.extend(rest.split_off(..len)?);
            }
        }
    }

    fn jpeg_part(&mut self, marker: u8, body: &[u8]) {
        let len = (body.len() + 2) as u16;
        self.data.extend([0xff, marker]);
        self.data.extend(len.to_be_bytes());
        self.data.extend(body);
    }

    fn png(&mut self, data: &[u8]) -> Option<()> {
        self.data.extend(&data[..8]);
        let mut rest = &data[8..];
        loop {
            let len = u32::from_be_bytes(*rest.first_chunk()?) as usize;
            // its length, its name and its checksum
            let part = rest.split_off(..len.checked_add(12)?)?;
            match &part[4..8] {
                b"IHDR" | b"PLTE" | b"IDAT" | b"tRNS" | b"cHRM" | b"gAMA" | b"sBIT" | b"sRGB"
                | b"cICP" | b"mDCV" | b"cLLI" | b"bKGD" | b"pHYs" | b"fcTL" | b"fdAT" => {}
                b"iCCP" if len <= COLORS => {}
                b"acTL" => self.moves = true,
                b"IEND" => {
                    self.data.extend(part);
                    self.hid |= !rest.is_empty();
                    return Some(());
                }
                _ => {
                    self.hid = true;
                    continue;
                }
            }
            self.data.extend(part);
        }
    }

    fn webp(&mut self, data: &[u8]) -> Option<()> {
        let mut rest = data;
        self.data.extend(rest.split_off(..12)?);
        let mut flags_at = None;
        while !rest.is_empty() {
            let len = u32::from_le_bytes(*rest.get(4..)?.first_chunk()?) as usize;
            let len = len.checked_add(8).filter(|len| *len <= rest.len())?;
            // an even number of bytes, but for some at the end
            let part = rest.split_off(..len.next_multiple_of(2).min(rest.len()))?;
            let from = self.data.len();
            match &part[..4] {
                b"VP8X" => {
                    self.data.extend(part);
                    flags_at = Some(from + 8);
                    if let Some(flags) = self.data.get_mut(from + 8) {
                        self.moves = *flags & 2 != 0;
                        *flags &= !0x0c; // it has no EXIF and no XMP now
                    }
                }
                b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF" => self.data.extend(part),
                b"ICCP" if len <= COLORS + 8 => self.data.extend(part),
                b"ICCP" => {
                    self.hid = true;
                    // it has no profile now
                    if let Some(flags) = flags_at.and_then(|at: usize| self.data.get_mut(at)) {
                        *flags &= !0x20;
                    }
                }
                _ => self.hid = true,
            }
            let size = (self.data.len() - 8) as u32;
            self.data[4..8].copy_from_slice(&size.to_le_bytes());
        }
        Some(())
    }
}

impl Bare {
    /// A GIF keeps its pictures, how long each one shows and how many times
    /// they play: no comment, and no note of the app that made it.
    fn gif(&mut self, data: &[u8]) -> Option<()> {
        // it may move
        self.moves = true;
        let mut rest = data;
        let head = rest.split_off(..13)?;
        self.data.extend(head);
        self.gif_colors(head[10], &mut rest)?;
        loop {
            let kind = *rest.split_off_first()?;
            match kind {
                0x3b => {
                    self.data.push(kind);
                    self.hid |= !rest.is_empty();
                    return Some(());
                }
                0x2c => {
                    // where it goes, its colors, then its pixels
                    let place = rest.split_off(..9)?;
                    self.data.push(kind);
                    self.data.extend(place);
                    self.gif_colors(place[8], &mut rest)?;
                    self.data.extend(rest.split_off(..1)?);
                    self.data.extend(gif_blocks(&mut rest)?);
                }
                0x21 => {
                    let label = *rest.split_off_first()?;
                    let blocks = gif_blocks(&mut rest)?;
                    let plays = label == 0xff
                        && blocks.len() == 17
                        && blocks.starts_with(b"\x0bNETSCAPE2.0\x03\x01");
                    // how long a picture shows, and what becomes of it
                    if label == 0xf9 || plays {
                        self.data.extend([kind, label]);
                        self.data.extend(blocks);
                    } else {
                        self.hid = true;
                    }
                }
                _ => return None,
            }
        }
    }

    /// The colors that follow, if these `flags` say that some do.
    fn gif_colors(&mut self, flags: u8, rest: &mut &[u8]) -> Option<()> {
        if flags & 0x80 != 0 {
            let len = 3usize << ((flags & 7) + 1);
            self.data.extend(rest.split_off(..len)?);
        }
        Some(())
    }
}

/// Whether this part of a JPEG is a whole color profile, and a small one.
fn is_colors(body: &[u8]) -> bool {
    body.starts_with(b"ICC_PROFILE\0\x01\x01") && body.len() <= 14 + COLORS
}

/// The blocks of a GIF that follow each other, to the empty one that ends
/// them, taken off `rest`.
fn gif_blocks<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let all = *rest;
    loop {
        let len = usize::from(*rest.split_off_first()?);
        if len == 0 {
            return Some(&all[..all.len() - rest.len()]);
        }
        rest.split_off(..len)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    const PLACE: &[u8] = b"48.8584 N, 2.2945 E";

    fn encoded(image: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut image: DynamicImage = image.into();
        if format == ImageFormat::Jpeg {
            image = image.to_rgb8().into();
        }
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// Red on the left, blue on the right.
    fn halves(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, _| match x < w / 2 {
            true => Rgba([255, 0, 0, 255]),
            false => Rgba([0, 0, 255, 255]),
        })
    }

    /// What no format packs well.
    fn noise(w: u32, h: u32, alpha: u8) -> RgbaImage {
        let mut n = 1u32;
        RgbaImage::from_fn(w, h, |_, _| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = n.to_be_bytes();
            Rgba([r, g, b, alpha])
        })
    }

    /// What a camera writes: the way up, and more.
    fn exif(up: u8) -> Vec<u8> {
        let mut out = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
        out.extend([up, 0, 0, 0, 0, 0, 0]);
        out.extend(PLACE);
        out
    }

    fn jpeg_part(marker: u8, body: &[u8]) -> Vec<u8> {
        let len = (body.len() as u16 + 2).to_be_bytes();
        [&[0xff, marker], &len[..], body].concat()
    }

    /// `parts` after the start of a JPEG.
    fn with_parts(jpeg: &[u8], parts: &[Vec<u8>]) -> Vec<u8> {
        [&jpeg[..2], &parts.concat(), &jpeg[2..]].concat()
    }

    fn png_part(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let len = (body.len() as u32).to_be_bytes();
        // nobody looks at this checksum
        [&len[..], name, body, &[0; 4]].concat()
    }

    /// `part` after the header of a PNG.
    fn with_png_part(png: &[u8], part: &[u8]) -> Vec<u8> {
        [&png[..33], part, &png[33..]].concat()
    }

    fn webp_part(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let len = (body.len() as u32).to_le_bytes();
        let even = &[0][..body.len() % 2];
        [name, &len[..], body, even].concat()
    }

    fn webp(parts: &[Vec<u8>]) -> Vec<u8> {
        let parts = parts.concat();
        let len = (parts.len() as u32 + 4).to_le_bytes();
        [b"RIFF", &len[..], b"WEBP", &parts].concat()
    }

    /// The header of a WebP of 8 x 4 with these flags.
    fn vp8x(flags: u8) -> Vec<u8> {
        webp_part(b"VP8X", &[flags, 0, 0, 0, 7, 0, 0, 3, 0, 0])
    }

    fn hides(data: &[u8], what: &[u8]) -> bool {
        data.windows(what.len()).any(|w| w == what)
    }

    fn light(name: &str, data: &[u8]) -> (String, Vec<u8>) {
        lighten(name.into(), data.to_vec()).unwrap()
    }

    fn looked(data: &[u8]) -> Look {
        look(data, data.len() as u64)
    }

    #[test]
    fn a_jpeg_loses_all_that_it_hides_and_none_of_its_pixels() {
        let bare = encoded(halves(32, 16), ImageFormat::Jpeg);
        let colors = jpeg_part(0xe2, b"ICC_PROFILE\0\x01\x01colors");
        let adobe = jpeg_part(0xee, b"Adobe\0\x64\0\0\0\0\x01");
        let kept = with_parts(&bare, &[colors.clone(), adobe.clone()]);
        assert_eq!(light("a.jpg", &kept), ("a.jpg".into(), kept.clone()));
        assert_eq!(looked(&kept), Look::Same);
        let hidden = [
            jpeg_part(0xe1, &[b"Exif\0\0", &exif(1)[..]].concat()),
            jpeg_part(0xe1, &[b"http://ns.adobe.com/xap/1.0/\0", PLACE].concat()),
            jpeg_part(0xe2, &[b"MPF\0", PLACE].concat()),
            jpeg_part(0xe0, &[b"JFXX\0", PLACE].concat()),
            jpeg_part(0xed, PLACE),
            jpeg_part(0xee, PLACE),
            jpeg_part(0xfe, PLACE),
        ];
        for part in hidden {
            let parts = [part, colors.clone(), adobe.clone()];
            let photo = with_parts(&bare, &parts);
            assert_eq!(looked(&photo), Look::Changes, "{:x}", parts[0][1]);
            assert_eq!(light("a.jpg", &photo).1, kept, "{:x}", parts[0][1]);
        }
        // a video after the photo
        let live = [&kept, PLACE].concat();
        assert_eq!(looked(&live), Look::Changes);
        assert_eq!(light("a.jpg", &live).1, kept);
    }

    #[test]
    fn the_thumbnail_of_a_jpeg_goes() {
        let bare = encoded(halves(32, 16), ImageFormat::Jpeg);
        assert_eq!(&bare[2..4], [0xff, 0xe0]);
        let head = &bare[6..20];
        assert_eq!(&head[..5], b"JFIF\0");
        let photo = [
            &bare[..2],
            &jpeg_part(0xe0, &[&head[..12], &[2, 1], PLACE].concat()),
            &bare[20..],
        ];
        let photo = photo.concat();
        assert_eq!(looked(&photo), Look::Changes);
        assert_eq!(light("a.jpg", &photo).1, bare);
        // one that is too short to have one is no such note
        let short = with_parts(&bare, &[jpeg_part(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0")]);
        assert_eq!(light("a.jpg", &short).1, bare);
    }

    #[test]
    fn what_a_jpeg_has_between_its_parts_goes() {
        let bare = encoded(halves(32, 16), ImageFormat::Jpeg);
        let odd = [
            vec![0xff, 0x01, 0xff, 0xd0],
            PLACE.to_vec(),
            vec![0xff, 0xff],
        ];
        assert_eq!(light("a.jpg", &with_parts(&bare, &odd)).1, bare);
    }

    #[test]
    fn the_scans_of_a_jpeg_are_kept_whole() {
        let start = [0xff, 0xd8];
        let size = jpeg_part(0xc2, &[8, 0, 16, 0, 32, 1, 1, 0x11, 0]);
        let first = [
            jpeg_part(0xda, b"one"),
            vec![1, 0xff, 0, 2, 0xff, 0xd3, 3, 0xff],
        ];
        let second = [
            jpeg_part(0xc4, b"table"),
            jpeg_part(0xda, b"two"),
            vec![4, 5],
        ];
        let end = vec![0xff, 0xd9];
        let scans = [&size, &first.concat(), &second.concat(), &end];
        let whole = [&start[..], &scans.map(|s| &s[..]).concat()].concat();
        let bare = strip(&whole).unwrap();
        assert_eq!(bare.data, whole);
        assert!(!bare.hid && !bare.moves);
        // without its end, all there is
        let cut = &whole[..whole.len() - 2];
        assert_eq!(strip(cut).unwrap().data, cut);
        // and without the end of a part, what comes before
        let cut = &whole[..12];
        assert_eq!(strip(cut).unwrap().data, start);
    }

    #[test]
    fn a_png_keeps_only_what_draws_it() {
        let bare = encoded(halves(32, 16), ImageFormat::Png);
        assert_eq!(light("a.png", &bare), ("a.png".into(), bare.clone()));
        assert_eq!(looked(&bare), Look::Same);
        for name in [b"tEXt", b"zTXt", b"iTXt", b"eXIf", b"tIME", b"caBX"] {
            let photo = with_png_part(&bare, &png_part(name, PLACE));
            assert_eq!(looked(&photo), Look::Changes);
            assert_eq!(light("a.png", &photo).1, bare);
        }
        for name in [b"gAMA", b"iCCP", b"tRNS", b"cICP", b"pHYs"] {
            let photo = with_png_part(&bare, &png_part(name, b"1234"));
            assert_eq!(strip(&photo).unwrap().data, photo);
            assert_eq!(looked(&photo), Look::Same);
        }
        let more = [&bare, PLACE].concat();
        assert_eq!(looked(&more), Look::Changes);
        assert_eq!(light("a.png", &more).1, bare);
        // cut in its last part
        let cut = &bare[..bare.len() - 1];
        assert_eq!(strip(cut).unwrap().data, bare[..bare.len() - 12]);
    }

    #[test]
    fn a_webp_keeps_only_what_draws_it() {
        let simple = encoded(halves(8, 4), ImageFormat::WebP);
        assert_eq!(light("a.webp", &simple), ("a.webp".into(), simple.clone()));
        assert_eq!(looked(&simple), Look::Same);
        let pixels = simple[12..].to_vec();
        let colors = webp_part(b"ICCP", b"colors");
        let photo = webp(&[
            vp8x(0x2c),
            colors.clone(),
            pixels.clone(),
            webp_part(b"EXIF", &exif(1)),
            webp_part(b"XMP ", PLACE),
        ]);
        assert_eq!(looked(&photo), Look::Changes);
        let bare = webp(&[vp8x(0x20), colors, pixels]);
        assert_eq!(light("a.webp", &photo).1, bare);
        assert_eq!(looked(&bare), Look::Same);
        // cut in its last part, or only without what makes it even
        let cut = &photo[..photo.len() - 2];
        assert_eq!(strip(cut).unwrap().data, bare);
        assert_eq!(lighten("a.webp".into(), cut.to_vec()), None);
        let odd = &photo[..photo.len() - 1];
        assert_eq!(PLACE.len() % 2, 1);
        assert_eq!(light("a.webp", odd).1, bare);
    }

    #[test]
    fn a_photo_on_its_side_is_put_upright() {
        // the way up is the only trace of the camera that matters
        let side = [b"Exif\0\0", &exif(6)[..]].concat();
        let bare = encoded(halves(32, 16), ImageFormat::Jpeg);
        let photo = with_parts(&bare, &[jpeg_part(0xe1, &side)]);
        let (name, made) = light("a.JPEG", &photo);
        assert_eq!(name, "a.JPEG");
        assert!(!hides(&made, PLACE) && !hides(&made, b"Exif"));
        let made = image::load_from_memory(&made).unwrap().to_rgb8();
        assert_eq!(made.dimensions(), (16, 32));
        assert!(made.get_pixel(8, 4).0[0] > 200 && made.get_pixel(8, 28).0[2] > 200);
    }

    #[test]
    fn a_large_photo_is_made_smaller() {
        // as heavy as a photo, with a note
        let mut photo = Vec::new();
        let pixels = DynamicImage::from(noise(3000, 1500, 255)).to_rgb8();
        let encoder = JpegEncoder::new_with_quality(&mut photo, 100);
        pixels.write_with_encoder(encoder).unwrap();
        let note = jpeg_part(0xfe, PLACE);
        let photo = with_parts(&photo, &[note]);
        assert_eq!(looked(&photo), Look::Changes);
        let (name, made) = light("a.jpg", &photo);
        assert_eq!(name, "a.jpg");
        assert!(made.len() < photo.len() / 4 * 3 && !hides(&made, PLACE));
        assert_eq!(size_of(&made), Some((2560, 1280)));
        assert_eq!(looked(&made), Look::Same, "once is enough");
    }

    #[test]
    fn pixels_that_are_not_packed_are() {
        let photo = noise(800, 600, 255);
        for (from, format) in [("a.b.png", ImageFormat::Png), ("a.b.bmp", ImageFormat::Bmp)] {
            let photo = encoded(photo.clone(), format);
            assert_eq!(looked(&photo), Look::Changes);
            let (name, made) = light(from, &photo);
            assert_eq!(name, "a.b.jpg");
            assert_eq!(size_of(&made), Some((800, 600)));
        }
        let small = encoded(noise(80, 60, 255), ImageFormat::Bmp);
        assert_eq!(light("a.bmp", &small), ("a.bmp".into(), small.clone()));
        assert_eq!(looked(&small), Look::Same);
    }

    #[test]
    fn what_shows_through_still_does() {
        let photo = encoded(noise(2600, 260, 100), ImageFormat::Png);
        let (name, made) = light("a.png", &photo);
        // smaller by too little: it keeps its pixels
        assert_eq!((name, made), ("a.png".into(), photo));
        let photo = encoded(noise(4000, 400, 100), ImageFormat::Png);
        let (name, made) = light("a.png", &photo);
        assert_eq!(name, "a.png");
        let made = image::load_from_memory(&made).unwrap().to_rgba8();
        assert_eq!(made.dimensions(), (2560, 256));
        assert_eq!(made.get_pixel(9, 9).0[3], 100);
    }

    #[test]
    fn only_the_colors_of_a_screen_are_kept() {
        let profile = |space: &[u8]| [&[7; 16], space, &[7; 40]].concat();
        let photo = |space: &[u8]| {
            let mut out = Vec::new();
            let mut encoder = PngEncoder::new(&mut out);
            encoder.set_icc_profile(profile(space)).unwrap();
            let image = DynamicImage::from(noise(800, 600, 255));
            image.write_with_encoder(encoder).unwrap();
            light("a.png", &out).1
        };
        assert!(hides(&photo(b"RGB "), &profile(b"RGB ")));
        assert!(!hides(&photo(b"CMYK"), b"ICC_PROFILE"));
        // nor one that is too large to be only that
        let profile = |len: usize| [&[7; 16], &b"RGB "[..], &vec![7; len - 20]].concat();
        let photo = |len: usize| {
            let mut out = Vec::new();
            let mut encoder = PngEncoder::new(&mut out);
            encoder.set_icc_profile(profile(len)).unwrap();
            let image = DynamicImage::from(noise(800, 600, 255));
            image.write_with_encoder(encoder).unwrap();
            light("a.png", &out).1
        };
        assert!(hides(&photo(COLORS), b"ICC_PROFILE"));
        assert!(!hides(&photo(COLORS + 1), b"ICC_PROFILE"));
    }

    #[test]
    fn a_color_profile_that_is_too_large_goes() {
        let (fits, large) = (vec![7; COLORS], vec![7; COLORS + 1]);
        let jpeg = encoded(halves(32, 16), ImageFormat::Jpeg);
        let colors = |n: &[u8], body: &[u8]| jpeg_part(0xe2, &[b"ICC_PROFILE\0", n, body].concat());
        let kept = with_parts(&jpeg, &[colors(&[1, 1], &fits)]);
        assert_eq!(looked(&kept), Look::Same);
        assert_eq!(light("a.jpg", &kept).1, kept);
        // or one in several parts
        let parts = [colors(&[1, 2], b"colors"), colors(&[2, 2], b"colors")];
        for photo in [vec![colors(&[1, 1], &large)], parts.to_vec()] {
            let photo = with_parts(&jpeg, &photo);
            assert_eq!(looked(&photo), Look::Changes);
            assert_eq!(light("a.jpg", &photo).1, jpeg);
        }

        let png = encoded(halves(32, 16), ImageFormat::Png);
        let kept = with_png_part(&png, &png_part(b"iCCP", &fits));
        assert_eq!(light("a.png", &kept).1, kept);
        let photo = with_png_part(&png, &png_part(b"iCCP", &large));
        assert_eq!(looked(&photo), Look::Changes);
        assert_eq!(light("a.png", &photo).1, png);

        let pixels = encoded(halves(8, 4), ImageFormat::WebP)[12..].to_vec();
        let kept = webp(&[vp8x(0x20), webp_part(b"ICCP", &fits), pixels.clone()]);
        assert_eq!(light("a.webp", &kept).1, kept);
        let photo = webp(&[vp8x(0x30), webp_part(b"ICCP", &large), pixels.clone()]);
        assert_eq!(looked(&photo), Look::Changes);
        let bare = webp(&[vp8x(0x10), pixels.clone()]);
        assert_eq!(light("a.webp", &photo).1, bare);
        // one that does not say what it holds
        let photo = webp(&[pixels.clone(), webp_part(b"ICCP", &large)]);
        assert_eq!(light("a.webp", &photo).1, webp(&[pixels]));
    }

    /// A part of a GIF that draws nothing, made of these blocks.
    fn gif_part(label: u8, blocks: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0x21, label];
        for b in blocks {
            out.push(b.len() as u8);
            out.extend(*b);
        }
        out.push(0);
        out
    }

    /// One pixel, with two colors of its own after the four of the file,
    /// and `parts` before it.
    fn gif(parts: &[Vec<u8>]) -> Vec<u8> {
        gif_with(parts, &[8; 6])
    }

    /// The same, with these colors of its own, if any.
    fn gif_with(parts: &[Vec<u8>], own: &[u8]) -> Vec<u8> {
        let head = b"GIF89a\x01\0\x01\0\x81\0\0";
        let flags = if own.is_empty() { 0 } else { 0x80 };
        let picture = [b"\x2c\0\0\0\0\x01\0\x01\0", &[flags][..]].concat();
        let pixels = [&[2, 2, 0x4c, 1, 0][..], &[0x3b]].concat();
        [head, &[9; 12][..], &parts.concat(), &picture, own, &pixels].concat()
    }

    #[test]
    fn a_gif_keeps_what_draws_it_and_how_it_plays() {
        let shows = gif_part(0xf9, &[&[4, 10, 0, 0]]);
        let plays = gif_part(0xff, &[b"NETSCAPE2.0", &[1, 0, 0]]);
        let bare = gif(&[plays.clone(), shows.clone()]);
        assert!(is_photo(&bare));
        assert_eq!(size_of(&bare), Some((1, 1)));
        assert_eq!(looked(&bare), Look::Same);
        assert_eq!(light("a.gif", &bare), ("a.gif".into(), bare.clone()));
        let hidden = [
            gif_part(0xfe, &[PLACE]),
            gif_part(0xfe, &[b"NETSCAPE2.0", &[1, 0, 0]]),
            gif_part(0xff, &[b"XMP DataXMP", PLACE, PLACE]),
            gif_part(0xff, &[b"XMP DataXMP", &[1, 0, 0]]),
            gif_part(0xff, &[b"NETSCAPE2.0", &[1, 0, 0, 0]]),
            gif_part(0x01, &[&[0; 12], PLACE]),
        ];
        for part in hidden {
            let photo = gif(&[plays.clone(), part, shows.clone()]);
            assert_eq!(looked(&photo), Look::Changes);
            assert_eq!(light("a.gif", &photo).1, bare);
            // and what follows it
            let more = [&photo[..], PLACE].concat();
            assert_eq!(looked(&more), Look::Changes);
            assert_eq!(light("a.gif", &more).1, bare);
        }
        let more = [&bare[..], PLACE].concat();
        assert_eq!(looked(&more), Look::Changes);
        assert_eq!(light("a.gif", &more).1, bare);
        // a picture in the colors of the file
        let photo = gif_with(&[gif_part(0xfe, &[PLACE])], &[]);
        assert_eq!(light("a.gif", &photo).1, gif_with(&[], &[]));
        // what the image crate writes, large or not, is never drawn again
        for side in [8, 1200] {
            let made = encoded(noise(side, side, 255), ImageFormat::Gif);
            assert_eq!(made.len() > LIGHT, side > 8);
            assert_eq!(looked(&made), Look::Same);
            assert_eq!(light("a.gif", &made), ("a.gif".into(), made.clone()));
        }
    }

    #[test]
    fn a_damaged_gif_leaves_as_it_is_if_it_hides_nothing() {
        let whole = gif(&[]);
        let cuts = [whole.len() - 1, whole.len() - 3, 30, 24, 20, 12];
        for cut in cuts.map(|at| &whole[..at]) {
            assert!(!strip(cut).unwrap().whole, "{}", cut.len());
            assert_eq!(light("a.gif", cut).1, cut);
        }
        let odd = [&whole[..25], &[0x99], &whole[25..]].concat();
        assert!(!strip(&odd).unwrap().whole);
        let hiding = gif(&[gif_part(0xfe, &[PLACE])]);
        let cut = hiding[..hiding.len() - 1].to_vec();
        assert_eq!(lighten("a.gif".into(), cut), None);
    }

    #[test]
    fn what_moves_is_not_drawn_again() {
        let png = encoded(noise(800, 600, 255), ImageFormat::Png);
        let moving = with_png_part(&png, &png_part(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]));
        assert_eq!(looked(&moving), Look::Same);
        assert_eq!(light("a.png", &moving), ("a.png".into(), moving.clone()));
        let pixels = encoded(halves(8, 4), ImageFormat::WebP)[12..].to_vec();
        for (flags, moves) in [(2, true), (0x2c, false)] {
            let photo = webp(&[vp8x(flags), pixels.clone()]);
            assert_eq!(strip(&photo).unwrap().moves, moves);
        }
    }

    #[test]
    fn when_a_photo_is_worth_drawing_again() {
        let png = |side: u32| {
            let size = [side.to_be_bytes(), 1u32.to_be_bytes()].concat();
            let start = b"\x89PNG\r\n\x1a\n".to_vec();
            [
                start,
                png_part(b"IHDR", &[&size[..], &[8, 6, 0, 0, 0]].concat()),
            ]
            .concat()
        };
        let jpeg = |side: u16| {
            let [a, b] = side.to_be_bytes();
            let size = jpeg_part(0xc0, &[8, 0, 1, a, b, 1, 1, 0x11, 0]);
            [vec![0xff, 0xd8], size].concat()
        };
        let large = |photo: &[u8], size| strip(photo).unwrap().is_large(size);
        assert!(large(&png(10), LIGHT + 1) && !large(&png(10), LIGHT));
        assert!(large(&png(16_384), LIGHT + 1) && !large(&png(16_385), LIGHT + 1));
        assert!(large(&jpeg(2561), LIGHT + 1) && !large(&jpeg(2560), LIGHT + 1));
        assert_eq!(look(&png(10), MAX_IN_MEMORY), Look::Changes);
        assert_eq!(look(&png(10), MAX_IN_MEMORY + 1), Look::Kept);
    }

    #[test]
    fn a_damaged_photo_leaves_as_it_is_if_it_hides_nothing() {
        let note = png_part(b"tEXt", PLACE);
        let mut png = encoded(halves(8, 4), ImageFormat::Png);
        let hiding = with_png_part(&png, &note);
        png.pop();
        assert_eq!(light("a.png", &png), ("a.png".into(), png.clone()));
        let hiding = hiding[..hiding.len() - 1].to_vec();
        assert_eq!(looked(&hiding), Look::Changes);
        assert_eq!(lighten("a.png".into(), hiding), None);
    }

    #[test]
    fn a_photo_loses_pixels_to_spare_a_quarter() {
        assert!(is_worth(299, 400) && !is_worth(300, 400));
    }

    #[test]
    fn other_files_are_left_alone() {
        for data in [&b"hello"[..], b"", b"%PDF-1.7", b"GIF89"] {
            assert_eq!(looked(data), Look::Same);
            assert!(!is_photo(data));
            assert_eq!(light("a", data), ("a".into(), data.to_vec()));
        }
        assert!(is_photo(&encoded(halves(8, 4), ImageFormat::Png)));
    }

    #[test]
    fn photos_and_videos_that_we_cannot_write_are_told() {
        let foreign: [&[u8]; 13] = [
            b"\0\0\0\x18ftypheic\0\0\0\0",
            b"\0\0\0\x18ftypmif1\0\0\0\0",
            b"\0\0\0\x18ftypavif\0\0\0\0",
            b"\0\0\0\x18ftypisom\0\0\0\0",
            b"\0\0\0\x14ftypqt  \0\0\0\0",
            b"\0\0\0\x08wide\0\0\0\0mdat",
            b"\0\0\x10\0moov\0\0\0\0",
            b"RIFF\0\0\0\0AVI LIST",
            b"\x1a\x45\xdf\xa3\x01\0\0\0",
            b"II*\0\x08\0\0\0",
            b"MM\0*\0\0\0\x08",
            b"\xff\x0a\0\0",
            b"\0\0\0\x0cJXL \r\n\x87\n",
        ];
        for head in foreign {
            assert_eq!(looked(head), Look::Kept, "{head:?}");
        }
        let sounds: [&[u8]; 4] = [
            b"\0\0\0\x18ftypM4A \0\0\0\0",
            b"RIFF\0\0\0\0WAVEfmt ",
            b"0000\0\0\0\0AVI LIST",
            b"OggS\0\x02\0\0\0\0\0\0",
        ];
        for head in sounds {
            assert_eq!(looked(head), Look::Same, "{head:?}");
        }
    }

    #[test]
    fn names_follow_the_kind_of_the_photo() {
        let to_jpg = |name: &str| renamed(name.into(), "jpg");
        for name in ["a.jpg", "a.JPG", "a.jpeg"] {
            assert_eq!(to_jpg(name), name);
        }
        assert_eq!(to_jpg("a.png"), "a.jpg");
        assert_eq!(to_jpg("photo"), "photo.jpg");
        assert_eq!(renamed("a.jpeg".into(), "png"), "a.png");
    }
}
