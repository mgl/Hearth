//! The layouts cameras and compositors give pictures in, as RGBA.

use crate::picture::{Order, Pixels};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// 4 bytes, the last one unused.
    Rgbx,
    Bgrx,
    /// 3 bytes.
    Rgb,
    Bgr,
    /// Y U Y V: 4 bytes for two pixels.
    Yuyv,
    /// Y, then U and V interleaved, at half the size.
    Nv12,
    /// Y, then U, then V, at half the size.
    I420,
    Jpeg,
}

/// A picture as it was captured.
#[derive(Debug, Clone, Copy)]
pub struct Raw<'a> {
    pub layout: Layout,
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// Bytes from a row to the next, of the first plane; those of the others
    /// follow from it. Not for JPEG.
    pub stride: usize,
}

/// BT.601 in studio range, times 2^13: what cameras use.
fn rgba(y: u8, u: u8, v: u8) -> [u8; 4] {
    let y = (y as i32 - 16) * 9539 + (1 << 12);
    let (u, v) = (u as i32 - 128, v as i32 - 128);
    let c = |c: i32| ((y + c) >> 13).clamp(0, 255) as u8;
    [c(13075 * v), c(-3209 * u - 6660 * v), c(16525 * u), 255]
}

impl<'a> Raw<'a> {
    /// As pixels, converted in `buf` if need be. `None` when bytes are
    /// missing.
    pub fn pixels(self, buf: &'a mut Vec<u8>) -> Option<Pixels<'a>> {
        let (w, h) = (self.width as usize, self.height as usize);
        let order = match self.layout {
            Layout::Rgbx => Order::Rgba,
            Layout::Bgrx => Order::Bgra,
            Layout::Jpeg => return jpeg(self.data, buf),
            _ => {
                if w == 0 || h == 0 || w > 1 << 14 || h > 1 << 14 {
                    return None;
                }
                buf.resize(w * h * 4, 255);
                self.convert(buf)?;
                return Pixels::new(buf, self.width, self.height, w * 4, Order::Rgba);
            }
        };
        Pixels::new(self.data, self.width, self.height, self.stride, order)
    }

    fn convert(&self, out: &mut [u8]) -> Option<()> {
        let (w, h, stride) = (self.width as usize, self.height as usize, self.stride);
        let row = |start: usize, stride: usize, y: usize, len: usize| {
            let at = start.checked_add(y.checked_mul(stride)?)?;
            self.data.get(at..at.checked_add(len)?)
        };
        let half = w.div_ceil(2);
        let chroma = stride.checked_mul(h)?;
        for (y, line) in out.chunks_exact_mut(w * 4).enumerate() {
            let px = line.as_chunks_mut::<4>().0;
            match self.layout {
                Layout::Rgb | Layout::Bgr => {
                    let bgr = self.layout == Layout::Bgr;
                    let src = row(0, stride, y, w * 3)?.as_chunks::<3>().0;
                    for (o, [a, b, c]) in px.iter_mut().zip(src) {
                        *o = if bgr {
                            [*c, *b, *a, 255]
                        } else {
                            [*a, *b, *c, 255]
                        };
                    }
                }
                Layout::Yuyv => {
                    let src = row(0, stride, y, half * 4)?.as_chunks::<4>().0;
                    for (o, [y0, u, y1, v]) in px.chunks_mut(2).zip(src) {
                        for (o, y) in o.iter_mut().zip([*y0, *y1]) {
                            *o = rgba(y, *u, *v);
                        }
                    }
                }
                Layout::Nv12 => {
                    let ys = row(0, stride, y, w)?;
                    let uv = row(chroma, stride, y / 2, half * 2)?.as_chunks::<2>().0;
                    for ((o, ys), [u, v]) in px.chunks_mut(2).zip(ys.chunks(2)).zip(uv) {
                        for (o, y) in o.iter_mut().zip(ys) {
                            *o = rgba(*y, *u, *v);
                        }
                    }
                }
                Layout::I420 => {
                    let ys = row(0, stride, y, w)?;
                    let s = stride / 2;
                    let us = row(chroma, s, y / 2, half)?;
                    let vs = row(chroma.checked_add(s * h.div_ceil(2))?, s, y / 2, half)?;
                    let uv = us.iter().zip(vs);
                    for ((o, ys), (u, v)) in px.chunks_mut(2).zip(ys.chunks(2)).zip(uv) {
                        for (o, y) in o.iter_mut().zip(ys) {
                            *o = rgba(*y, *u, *v);
                        }
                    }
                }
                Layout::Rgbx | Layout::Bgrx | Layout::Jpeg => unreachable!("handled by `pixels`"),
            }
        }
        Some(())
    }
}

fn jpeg<'a>(data: &[u8], buf: &'a mut Vec<u8>) -> Option<Pixels<'a>> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = JpegDecoder::new_with_options(ZCursor::new(data), options);
    *buf = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    Pixels::new(buf, w as u32, h as u32, w * 4, Order::Rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4 × 2, red on the left and blue on the right.
    fn check(layout: Layout, data: &[u8], stride: usize) {
        let raw = Raw {
            layout,
            data,
            width: 4,
            height: 2,
            stride,
        };
        let mut buf = Vec::new();
        let px = raw.pixels(&mut buf).unwrap();
        assert_eq!((px.width, px.height), (4, 2));
        for (y, x, want) in [
            (0, 0, [255, 0, 0]),
            (1, 1, [255, 0, 0]),
            (0, 2, [0, 0, 255]),
            (1, 3, [0, 0, 255]),
        ] {
            let p = &px.data[y * px.stride + x * 4..][..4];
            let got = match px.order {
                Order::Rgba => [p[0], p[1], p[2]],
                Order::Bgra => [p[2], p[1], p[0]],
            };
            assert!(
                got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2),
                "{layout:?} at {x},{y}: {got:?}"
            );
        }
        let short = Raw {
            data: &data[..data.len() - 1],
            ..raw
        };
        assert!(short.pixels(&mut Vec::new()).is_none(), "{layout:?}");
    }

    #[test]
    fn every_layout_gives_the_same_picture() {
        // red and blue in BT.601
        let (r, b) = ([81, 90, 240], [41, 240, 110]);
        let rows = |row: &[u8], pad: usize| {
            let mut v = row.to_vec();
            v.resize(row.len() + pad, 7);
            v.extend_from_slice(row);
            v
        };
        check(
            Layout::Rgbx,
            &rows(
                &[
                    [255, 0, 0, 0],
                    [255, 0, 0, 0],
                    [0, 0, 255, 0],
                    [0, 0, 255, 0],
                ]
                .concat(),
                4,
            ),
            20,
        );
        check(
            Layout::Bgrx,
            &rows(
                &[
                    [0, 0, 255, 0],
                    [0, 0, 255, 0],
                    [255, 0, 0, 0],
                    [255, 0, 0, 0],
                ]
                .concat(),
                0,
            ),
            16,
        );
        check(
            Layout::Rgb,
            &rows(
                &[[255, 0, 0], [255, 0, 0], [0, 0, 255], [0, 0, 255]].concat(),
                4,
            ),
            16,
        );
        check(
            Layout::Bgr,
            &rows(
                &[[0, 0, 255], [0, 0, 255], [255, 0, 0], [255, 0, 0]].concat(),
                0,
            ),
            12,
        );
        check(
            Layout::Yuyv,
            &rows(&[r[0], r[1], r[0], r[2], b[0], b[1], b[0], b[2]], 2),
            10,
        );
        let ys = [r[0], r[0], b[0], b[0], 7, 7];
        check(
            Layout::Nv12,
            &[&ys[..], &ys, &[r[1], r[2], b[1], b[2]]].concat(),
            6,
        );
        check(
            Layout::I420,
            &[&ys[..], &ys, &[r[1], b[1], 7, r[2], b[2]]].concat(),
            6,
        );
    }

    #[test]
    fn odd_sizes_and_nonsense() {
        let raw = |layout, data, width, height, stride| Raw {
            layout,
            data,
            width,
            height,
            stride,
        };
        let mut buf = Vec::new();
        let grey = [128; 64];
        for (layout, len) in [(Layout::Nv12, 9 + 3 + 4), (Layout::Yuyv, 8 * 2 + 8)] {
            let stride = if layout == Layout::Yuyv { 8 } else { 3 };
            assert!(
                raw(layout, &grey[..len.max(9 + 3 + 4)], 3, 3, stride)
                    .pixels(&mut buf)
                    .is_some()
            );
            assert_eq!(buf.len(), 36);
        }
        for layout in [
            Layout::Rgb,
            Layout::Yuyv,
            Layout::Nv12,
            Layout::I420,
            Layout::Bgrx,
        ] {
            for (w, h, stride) in [
                (0, 1, 4),
                (1, 0, 4),
                (4, 4, usize::MAX),
                (u32::MAX, u32::MAX, 4),
            ] {
                assert!(raw(layout, &grey, w, h, stride).pixels(&mut buf).is_none());
            }
        }
        assert!(raw(Layout::Jpeg, &grey, 4, 4, 0).pixels(&mut buf).is_none());
    }
}
