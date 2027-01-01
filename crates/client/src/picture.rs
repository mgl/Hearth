//! Pictures of people and groups: small enough to go inside messages, so
//! that the relay learns nothing of them and nobody has to fetch them.

use anyhow::{Context, Result, ensure};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageReader, Limits, RgbImage, Rgba, RgbaImage};
use std::io::Cursor;

/// Pixels on each side.
pub const PICTURE_SIDE: u32 = 128;
/// Bytes, at most.
pub const PICTURE_MAX: usize = 12 << 10;
/// Pixels on each side of the image a picture is made from, at most: enough
/// for any photo, and it bounds the memory it takes.
pub(crate) const SOURCE_SIDE: u32 = 16_384;
const SOURCE_BYTES: u64 = 512 << 20;

/// An image, the right way up, and its color profile.
pub(crate) fn read(image: &[u8]) -> Result<(DynamicImage, Option<Vec<u8>>)> {
    let mut reader = ImageReader::new(Cursor::new(image))
        .with_guessed_format()
        .context("this is not an image")?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(SOURCE_SIDE);
    limits.max_image_height = Some(SOURCE_SIDE);
    limits.max_alloc = Some(SOURCE_BYTES);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .context("this image is not supported")?;
    // photos of phones say in their metadata which side is up
    let orientation = image::ImageDecoder::orientation(&mut decoder);
    let colors = image::ImageDecoder::icc_profile(&mut decoder);
    let mut image = DynamicImage::from_decoder(decoder).context("this image cannot be read")?;
    if let Ok(o) = orientation {
        image.apply_orientation(o);
    }
    Ok((image, colors.ok().flatten()))
}

/// Over white: JPEG has no transparency.
fn flatten(image: &DynamicImage) -> RgbImage {
    let white = Rgba([255; 4]);
    let mut flat = RgbaImage::from_pixel(image.width(), image.height(), white);
    image::imageops::overlay(&mut flat, &image.to_rgba8(), 0, 0);
    DynamicImage::from(flat).to_rgb8()
}

/// What to make of an image. It takes a moment: not for the UI thread, and
/// in a browser for a worker of its own (`make_aside`).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Make {
    /// [`make_picture`].
    Picture,
    /// [`preview`], with the longest side.
    Preview(u32),
}

impl Make {
    pub fn of(self, image: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Self::Picture => make_picture(image).map_err(|e| e.to_string()),
            Self::Preview(side) => {
                preview(image, side).ok_or_else(|| "this image cannot be read".into())
            }
        }
    }
}

/// The whole of an image in a JPEG of at most `side` pixels on each side, or
/// none if it cannot be read. It takes a moment: not for the UI thread.
pub fn preview(image: &[u8], side: u32) -> Option<Vec<u8>> {
    let (image, _) = read(image).ok()?;
    let small = match image.width().max(image.height()) > side {
        true => image.thumbnail(side, side),
        false => image,
    };
    let mut out = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut out, 80);
    flatten(&small).write_with_encoder(encoder).ok()?;
    Some(out)
}

/// Make a picture of the middle of an image. It takes a moment: not for the
/// UI thread.
pub fn make_picture(image: &[u8]) -> Result<Vec<u8>> {
    let (image, _) = read(image)?;
    let (w, h) = image.dimensions();
    let side = w.min(h);
    ensure!(side > 0, "this image is empty");
    let square = image.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let small = square.resize_exact(PICTURE_SIDE, PICTURE_SIDE, FilterType::Triangle);
    let flat = flatten(&small);
    for quality in [85, 70, 50, 30, 10] {
        let mut out = Vec::new();
        flat.write_with_encoder(JpegEncoder::new_with_quality(&mut out, quality))?;
        if out.len() <= PICTURE_MAX {
            return Ok(out);
        }
    }
    anyhow::bail!("this image does not fit")
}

/// Whether this may be shown as a picture: what [`make_picture`] makes, and
/// nothing else that a peer could send.
pub(crate) fn is_picture(data: &[u8]) -> bool {
    is_jpeg(data, PICTURE_MAX, PICTURE_SIDE)
}

/// Whether it is a JPEG of at most `max` bytes, and `side` pixels on each side.
fn is_jpeg(data: &[u8], max: usize, side: u32) -> bool {
    data.len() <= max
        && matches!(imagesize::image_type(data), Ok(imagesize::ImageType::Jpeg))
        && imagesize::blob_size(data).is_ok_and(|s| s.width.max(s.height) <= side as usize)
}

/// Pixels on each side of the picture of a link, and its bytes, at most.
pub const PREVIEW_SIDE: u32 = 320;
pub const PREVIEW_MAX: usize = 24 << 10;

pub(crate) fn is_preview(data: &[u8]) -> bool {
    is_jpeg(data, PREVIEW_MAX, PREVIEW_SIDE)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::ImageFormat;

    fn encoded(image: RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// A picture of one color.
    pub fn picture(shade: u8) -> Vec<u8> {
        let image = RgbaImage::from_pixel(200, 200, Rgba([shade, shade, shade, 255]));
        make_picture(&encoded(image, ImageFormat::Png)).unwrap()
    }

    #[test]
    fn what_is_asked_of_an_image_is_made() {
        let image = encoded(RgbaImage::new(300, 100), ImageFormat::Png);
        let side = |made: Vec<u8>| image::load_from_memory(&made).unwrap().width();
        assert_eq!(side(Make::Picture.of(&image).unwrap()), PICTURE_SIDE);
        assert_eq!(side(Make::Preview(30).of(&image).unwrap()), 30);
        assert!(Make::Picture.of(b"text").is_err());
        assert!(Make::Preview(30).of(b"text").is_err());
    }

    #[test]
    fn a_picture_is_the_middle_of_an_image() {
        // red, but for a blue square in the middle
        let color = |along| match along {
            200..400 => Rgba([0, 0, 255, 255]),
            _ => Rgba([255, 0, 0, 255]),
        };
        let wide = RgbaImage::from_fn(600, 200, |x, _| color(x));
        let tall = RgbaImage::from_fn(200, 600, |_, y| color(y));
        for image in [wide, tall] {
            let made = make_picture(&encoded(image, ImageFormat::Png)).unwrap();
            assert!(is_picture(&made));
            let made = image::load_from_memory(&made).unwrap().to_rgb8();
            assert_eq!(made.dimensions(), (PICTURE_SIDE, PICTURE_SIDE));
            for at in [(2, 2), (64, 64), (125, 125)] {
                let [r, _, b] = made.get_pixel(at.0, at.1).0;
                assert!(r < 20 && b > 230, "{at:?}");
            }
        }
    }

    #[test]
    fn a_preview_is_the_whole_image_and_no_larger() {
        let size = |w, h| {
            let image = RgbaImage::from_pixel(w, h, Rgba([9, 9, 9, 0]));
            let p = preview(&encoded(image, ImageFormat::Png), 100).unwrap();
            let p = image::load_from_memory(&p).unwrap().to_rgb8();
            assert!(p.pixels().all(|p| p.0.iter().all(|c| *c > 250)), "white");
            p.dimensions()
        };
        assert_eq!(size(400, 200), (100, 50));
        assert_eq!(size(100, 100), (100, 100));
        assert_eq!(size(30, 20), (30, 20));
        assert!(preview(b"not an image", 100).is_none());
    }

    #[test]
    fn what_is_transparent_is_white() {
        let made = make_picture(&encoded(RgbaImage::new(64, 64), ImageFormat::Png)).unwrap();
        let made = image::load_from_memory(&made).unwrap().to_rgb8();
        assert!(made.get_pixel(64, 64).0.iter().all(|c| *c > 250));
    }

    #[test]
    fn the_busiest_image_fits() {
        let mut n = 1u32;
        let noise = RgbaImage::from_fn(PICTURE_SIDE, PICTURE_SIDE, |_, _| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = n.to_be_bytes();
            Rgba([r, g, b, 255])
        });
        let made = make_picture(&encoded(noise, ImageFormat::Png)).unwrap();
        assert!(is_picture(&made), "{} bytes", made.len());
    }

    #[test]
    fn only_a_small_jpeg_is_a_picture() {
        assert!(make_picture(b"not an image").is_err());
        assert!(!is_picture(b"not an image") && !is_picture(&[]));
        let small = RgbaImage::new(8, 8);
        assert!(!is_picture(&encoded(small, ImageFormat::Png)));
        let jpeg = |side| {
            let image = DynamicImage::from(RgbaImage::new(side, side)).to_rgb8();
            let mut out = Cursor::new(Vec::new());
            image.write_to(&mut out, ImageFormat::Jpeg).unwrap();
            out.into_inner()
        };
        assert!(is_picture(&jpeg(PICTURE_SIDE)));
        assert!(!is_picture(&jpeg(PICTURE_SIDE + 1)));
        let mut long = jpeg(PICTURE_SIDE);
        long.resize(PICTURE_MAX, 0);
        assert!(is_picture(&long));
        long.push(0);
        assert!(!is_picture(&long));
    }
}
