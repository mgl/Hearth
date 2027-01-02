//! Pixels: sizes, and conversions between what cameras, screens and windows
//! have (RGB) and what the codec takes (I420, BT.709, studio range).

/// Order of the bytes of a pixel; the fourth is opacity, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Rgba,
    Bgra,
}

/// A picture of 4 bytes per pixel.
#[derive(Debug, Clone, Copy)]
pub struct Pixels<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// Bytes from a row to the next.
    pub stride: usize,
    pub order: Order,
}

impl<'a> Pixels<'a> {
    /// `None` if there are not enough bytes, or no pixel.
    pub fn new(
        data: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
        order: Order,
    ) -> Option<Self> {
        let row = width as usize * 4;
        let needed = stride
            .checked_mul((height as usize).checked_sub(1)?)?
            .checked_add(row)?;
        (width > 0 && stride >= row && data.len() >= needed).then_some(Self {
            data,
            width,
            height,
            stride,
            order,
        })
    }

    /// A part of it, from `x` and `y`. `None` if it is not all inside.
    pub fn part(&self, x: u32, y: u32, width: u32, height: u32) -> Option<Self> {
        let inside = x.checked_add(width)? <= self.width && y.checked_add(height)? <= self.height;
        let from = y as usize * self.stride + x as usize * 4;
        let data = self.data.get(from..).filter(|_| inside)?;
        Self::new(data, width, height, self.stride, self.order)
    }

    fn row(&self, y: usize) -> &'a [u8] {
        &self.data[y * self.stride..][..self.width as usize * 4]
    }
}

/// A picture as the codec takes it: planes without padding, even sizes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I420 {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// The size of a `width` × `height` picture made to fit in `max`, never
/// larger than it is, in even numbers.
pub fn fit((width, height): (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
    let (mw, mh) = (u64::from(max.0), u64::from(max.1));
    let (fw, fh) = if w <= mw && h <= mh {
        (w, h)
    } else if w * mh >= h * mw {
        (mw, h * mw / w)
    } else {
        (w * mh / h, mh)
    };
    let even = |n: u64| (n as u32 & !1).max(2);
    (even(fw), even(fh))
}

/// A picture made small, to show what a screen or a window looks like:
/// opaque BGRA, without padding.
#[derive(Clone, PartialEq, Eq)]
pub struct Small {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// `src` made to [fit] in `max`, averaged so that it stays readable.
pub fn small(src: Pixels, max: (u32, u32)) -> Small {
    let (width, height) = fit((src.width, src.height), max);
    let (w, h) = (width as usize, height as usize);
    let mut bgra = vec![0; w * h * 4];
    let mut resize = Resize::default();
    resize.set([src.width as usize, src.height as usize, w, h]);
    resize.run::<4>(|y| src.row(y), &mut bgra);
    for px in bgra.as_chunks_mut::<4>().0 {
        if src.order == Order::Rgba {
            px.swap(0, 2);
        }
        px[3] = 255;
    }
    Small {
        width,
        height,
        bgra,
    }
}

/// Left and right swapped, in a picture of 4 bytes per pixel without padding.
pub fn mirror(data: &mut [u8], width: u32) {
    for row in data.chunks_exact_mut((width as usize * 4).max(1)) {
        row.as_chunks_mut::<4>().0.reverse();
    }
}

/// For each output position, the first input position and the weights (of 256
/// in all) of it and those that follow.
fn weights(from: usize, to: usize) -> Vec<(usize, Vec<u32>)> {
    (0..to)
        .map(|i| {
            // in units of 1/to of an input pixel
            let (start, end) = (i * from, (i + 1) * from);
            let first = start / to;
            let last = end.div_ceil(to);
            let mut w: Vec<u32> = (first..last)
                .map(|p| {
                    let covered = ((p + 1) * to).min(end) - (p * to).max(start);
                    (covered * 256 / from) as u32
                })
                .collect();
            let rest = 256 - w.iter().sum::<u32>();
            let largest = (0..w.len()).max_by_key(|k| w[*k]).unwrap();
            w[largest] += rest;
            (first, w)
        })
        .collect()
}

/// From a size to a smaller one: `[from width, from height, width, height]`.
#[derive(Default)]
struct Resize {
    sizes: [usize; 4],
    columns: Vec<(usize, Vec<u32>)>,
    rows: Vec<(usize, Vec<u32>)>,
    sums: Vec<u32>,
}

impl Resize {
    fn set(&mut self, sizes: [usize; 4]) {
        if self.sizes != sizes {
            self.columns = weights(sizes[0], sizes[2]);
            self.rows = weights(sizes[1], sizes[3]);
            self.sizes = sizes;
        }
    }

    /// Pixels of `N` bytes.
    fn run<'a, const N: usize>(&mut self, row: impl Fn(usize) -> &'a [u8], out: &mut [u8]) {
        let [from, _, w, _] = self.sizes;
        for ((first, rows), line) in self.rows.iter().zip(out.chunks_exact_mut(w * N)) {
            self.sums.clear();
            self.sums.resize(from * N, 0);
            for (k, weight) in rows.iter().enumerate() {
                for (sum, b) in self.sums.iter_mut().zip(row(first + k)) {
                    *sum += u32::from(*b) * weight;
                }
            }
            for ((first, columns), px) in self.columns.iter().zip(line.as_chunks_mut::<N>().0) {
                let mut sum = [0u32; N];
                let inputs = self.sums[first * N..].as_chunks::<N>().0;
                for (weight, input) in columns.iter().zip(inputs) {
                    for (s, i) in sum.iter_mut().zip(input) {
                        *s += i / 16 * weight;
                    }
                }
                *px = sum.map(|s| ((s + (1 << 11)) >> 12).min(255) as u8);
            }
        }
    }
}

/// Scales pictures down, averaging, so that text stays readable.
#[derive(Default)]
pub struct Scaler {
    pixels: Resize,
    chroma: Resize,
    out: Vec<u8>,
}

impl Scaler {
    /// `src` as I420, `width` × `height` (even, and not larger than it but
    /// for a pixel of padding).
    pub fn convert(&mut self, src: Pixels, (width, height): (u32, u32), out: &mut I420) {
        if (src.width, src.height) == (width, height) {
            return to_i420(src, out);
        }
        let (w, h) = (width as usize, height as usize);
        self.pixels
            .set([src.width as usize, src.height as usize, w, h]);
        self.out.resize(w * h * 4, 0);
        self.pixels.run::<4>(|y| src.row(y), &mut self.out);
        let scaled = Pixels {
            data: &self.out,
            width,
            height,
            stride: w * 4,
            order: src.order,
        };
        to_i420(scaled, out);
    }

    /// The same from a picture already converted, without its last column or
    /// row if it is alone.
    pub fn shrink(&mut self, src: Planes, (width, height): (u32, u32), out: &mut I420) {
        let (from_w, from_h) = (src.width as usize & !1, src.height as usize & !1);
        let (w, h) = (width as usize, height as usize);
        (out.width, out.height) = (width, height);
        self.pixels.set([from_w, from_h, w, h]);
        out.y.resize(w * h, 0);
        self.pixels
            .run::<1>(|y| &src.y[y * src.y_stride..][..from_w], &mut out.y);
        self.chroma.set([from_w / 2, from_h / 2, w / 2, h / 2]);
        for (from, to) in [(src.u, &mut out.u), (src.v, &mut out.v)] {
            to.resize(w * h / 4, 0);
            self.chroma
                .run::<1>(|y| &from[y * src.uv_stride..][..from_w / 2], to);
        }
    }
}

/// BT.709 in studio range, times 2^15.
const Y_RGB: [i32; 3] = [5983, 20127, 2032];
const U_RGB: [i32; 3] = [-3298, -11094, 14392];
const V_RGB: [i32; 3] = [14392, -13073, -1319];

fn to_i420(src: Pixels, out: &mut I420) {
    let (w, h) = (src.width as usize, src.height as usize);
    debug_assert!(w.is_multiple_of(2) && h.is_multiple_of(2));
    (out.width, out.height) = (src.width, src.height);
    out.y.resize(w * h, 0);
    out.u.resize(w * h / 4, 0);
    out.v.resize(w * h / 4, 0);
    // the coefficients in the order of the bytes
    let ordered = |c: [i32; 3]| match src.order {
        Order::Rgba => c,
        Order::Bgra => [c[2], c[1], c[0]],
    };
    let (cy, cu, cv) = (ordered(Y_RGB), ordered(U_RGB), ordered(V_RGB));
    let dot = |c: [i32; 3], p: [i32; 3]| c[0] * p[0] + c[1] * p[1] + c[2] * p[2];
    for y in 0..h {
        let line = src.row(y).as_chunks::<4>().0;
        for (o, p) in out.y[y * w..][..w].iter_mut().zip(line) {
            let p = [i32::from(p[0]), i32::from(p[1]), i32::from(p[2])];
            *o = ((dot(cy, p) + (16 << 15) + (1 << 14)) >> 15) as u8;
        }
    }
    // no color, and a half to round
    const MIDDLE: i32 = (128 << 17) + (1 << 16);
    for y in 0..h / 2 {
        let (a, b) = (
            src.row(2 * y).as_chunks::<8>().0,
            src.row(2 * y + 1).as_chunks::<8>().0,
        );
        let us = &mut out.u[y * w / 2..][..w / 2];
        let vs = &mut out.v[y * w / 2..][..w / 2];
        for (((u, v), a), b) in us.iter_mut().zip(vs).zip(a).zip(b) {
            // the sum of four pixels: two more bits
            let c = |i: usize| {
                i32::from(a[i]) + i32::from(a[i + 4]) + i32::from(b[i]) + i32::from(b[i + 4])
            };
            let p = [c(0), c(1), c(2)];
            *u = ((dot(cu, p) + MIDDLE) >> 17) as u8;
            *v = ((dot(cv, p) + MIDDLE) >> 17) as u8;
        }
    }
}

/// How a decoded picture encodes its colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    /// BT.601, otherwise BT.709.
    pub bt601: bool,
    /// 0 to 255, otherwise 16 to 235.
    pub full: bool,
}

impl Colors {
    pub const OURS: Self = Self {
        bt601: false,
        full: false,
    };
}

/// Decoded planes, with their padding.
#[derive(Debug, Clone, Copy)]
pub struct Planes<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub y_stride: usize,
    pub uv_stride: usize,
    pub colors: Colors,
}

impl I420 {
    pub fn planes(&self) -> Planes<'_> {
        Planes {
            width: self.width,
            height: self.height,
            y: &self.y,
            u: &self.u,
            v: &self.v,
            y_stride: self.width as usize,
            uv_stride: self.width as usize / 2,
            colors: Colors::OURS,
        }
    }
}

/// As windows take it: opaque BGRA. `mirror`: as in a mirror.
pub fn to_bgra(p: Planes, mirror: bool) -> Vec<u8> {
    let (w, h) = (p.width as usize, p.height as usize);
    let mut out = vec![0; w * h * 4];
    // times 2^13
    let (r_v, g_u, g_v, b_u) = if p.colors.bt601 {
        (11485, -2819, -5850, 14516)
    } else {
        (12901, -1535, -3835, 15201)
    };
    let (gain, base) = if p.colors.full { (8192, 0) } else { (9539, 16) };
    let chroma = |c: i32| if p.colors.full { c } else { c * 255 / 224 };
    let (r_v, g_u, g_v, b_u) = (chroma(r_v), chroma(g_u), chroma(g_v), chroma(b_u));
    for (y, line) in out.chunks_exact_mut(w * 4).enumerate() {
        let ys = &p.y[y * p.y_stride..][..w];
        let us = &p.u[y / 2 * p.uv_stride..][..w.div_ceil(2)];
        let vs = &p.v[y / 2 * p.uv_stride..][..w.div_ceil(2)];
        let pairs = line.chunks_mut(8).zip(ys.chunks(2)).zip(us.iter().zip(vs));
        for ((px, ys), (u, v)) in pairs {
            let (u, v) = (i32::from(*u) - 128, i32::from(*v) - 128);
            let (r, g, b) = (r_v * v, g_u * u + g_v * v, b_u * u);
            for (px, y) in px.as_chunks_mut::<4>().0.iter_mut().zip(ys) {
                let y = (i32::from(*y) - base) * gain + (1 << 12);
                let c = |c: i32| ((y + c) >> 13).clamp(0, 255) as u8;
                *px = [c(b), c(g), c(r), 255];
            }
        }
        if mirror {
            line.as_chunks_mut::<4>().0.reverse();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_the_pixels_at_its_place() {
        // 4 by 3, each pixel numbered, in rows of 5
        let data: Vec<u8> = (0..15u8).flat_map(|n| [n; 4]).collect();
        let all = Pixels::new(&data, 4, 3, 20, Order::Bgra).unwrap();
        let part = all.part(1, 1, 3, 2).unwrap();
        assert_eq!((part.width, part.height, part.stride), (3, 2, 20));
        assert_eq!(part.row(0), [[6u8; 4], [7; 4], [8; 4]].concat());
        assert_eq!(part.row(1), [[11u8; 4], [12; 4], [13; 4]].concat());
        assert_eq!(all.part(0, 0, 4, 3).unwrap().data, all.data);
        assert_eq!(all.part(3, 2, 1, 1).unwrap().row(0), [13; 4]);
        for (x, y, w, h) in [(2, 0, 3, 1), (0, 2, 1, 2), (4, 0, 1, 1), (0, 3, 1, 1)] {
            assert!(all.part(x, y, w, h).is_none(), "{x} {y} {w} {h}");
        }
        assert!(all.part(0, 0, 0, 1).is_none());
        assert!(all.part(u32::MAX, 0, 2, 1).is_none());
        assert!(all.part(0, u32::MAX, 1, 2).is_none());
    }

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        px.repeat((w * h) as usize)
    }

    fn i420(data: &[u8], w: u32, h: u32, order: Order, to: (u32, u32)) -> I420 {
        let mut out = I420::default();
        let px = Pixels::new(data, w, h, w as usize * 4, order).unwrap();
        Scaler::default().convert(px, to, &mut out);
        out
    }

    #[test]
    fn a_small_picture_fits_and_keeps_its_colors() {
        // left half red, right half blue, see-through, with padded rows
        let (w, h, stride) = (8usize, 4usize, 40usize);
        let mut data = vec![9; stride * h];
        for y in 0..h {
            for x in 0..w {
                let px = if x < w / 2 {
                    [200, 0, 0, 0]
                } else {
                    [0, 0, 100, 0]
                };
                data[y * stride + x * 4..][..4].copy_from_slice(&px);
            }
        }
        let src = Pixels::new(&data, w as u32, h as u32, stride, Order::Rgba).unwrap();
        let s = small(src, (4, 4));
        assert_eq!((s.width, s.height), (4, 2));
        let (red, blue) = ([0, 0, 200, 255], [100, 0, 0, 255]);
        assert_eq!(s.bgra, [red, red, blue, blue].repeat(2).concat());
        // the other order is kept as it is
        let src = Pixels {
            order: Order::Bgra,
            ..src
        };
        let (left, right) = ([200, 0, 0, 255], [0, 0, 100, 255]);
        let kept = [left, left, right, right].repeat(2).concat();
        assert_eq!(small(src, (4, 4)).bgra, kept);
        // never larger than it is
        let s = small(src, (100, 100));
        assert_eq!((s.width, s.height, s.bgra.len()), (8, 4, 8 * 4 * 4));
        assert_eq!(s.bgra[..4], left);
    }

    #[test]
    fn a_mirror_swaps_left_and_right_in_each_row() {
        let px = |n: u8| [n, n + 1, n + 2, n + 3];
        let mut p = [px(0), px(10), px(20), px(30), px(40), px(50)].concat();
        mirror(&mut p, 3);
        let mirrored = [px(20), px(10), px(0), px(50), px(40), px(30)].concat();
        assert_eq!(p, mirrored);
        mirror(&mut p, 0); // nothing to swap
        assert_eq!(p, mirrored);
    }

    #[test]
    fn colors_as_the_standard_has_them() {
        // red, green, blue, white, black, in BT.709 studio range
        for (rgb, yuv) in [
            ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]),
            ([0, 0, 255], [32, 240, 118]),
            ([255, 255, 255], [235, 128, 128]),
            ([0, 0, 0], [16, 128, 128]),
            // 34.3, 117.9 and 171.9: rounded
            ([100, 0, 0], [34, 118, 172]),
        ] {
            let [r, g, b] = rgb;
            for (px, order) in [([r, g, b, 9], Order::Rgba), ([b, g, r, 9], Order::Bgra)] {
                let i = i420(&solid(4, 2, px), 4, 2, order, (4, 2));
                assert_eq!((i.y.len(), i.u.len(), i.v.len()), (8, 2, 2));
                assert_eq!([i.y[7], i.u[1], i.v[1]], yuv, "{rgb:?}");
                let back = to_bgra(i.planes(), false);
                for (got, want) in back[..4].iter().zip([b, g, r, 255]) {
                    assert!(got.abs_diff(want) <= 2, "{rgb:?}: {:?}", &back[..4]);
                }
            }
        }
    }

    #[test]
    fn colors_stay_where_they_are() {
        // red over blue
        let data: Vec<u8> = (0..4 * 4)
            .flat_map(|i| {
                if i < 8 {
                    [255, 0, 0, 0]
                } else {
                    [0, 0, 255, 0]
                }
            })
            .collect();
        let back = to_bgra(i420(&data, 4, 4, Order::Rgba, (4, 4)).planes(), false);
        for (i, p) in back.as_chunks::<4>().0.iter().enumerate() {
            let want = if i < 8 { [0, 0, 255] } else { [255, 0, 0] };
            let near = p.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(near, "{i}: {p:?}");
        }
    }

    #[test]
    fn the_colors_of_others() {
        // red then green as BT.601 has them, in studio then full range
        for (full, [y, u, v], [b, g, r]) in [
            (false, [81, 90, 240], [0, 0, 255]),
            (true, [76, 85, 255], [0, 0, 255]),
            (false, [145, 54, 34], [0, 255, 0]),
            (true, [150, 44, 21], [0, 255, 0]),
        ] {
            let p = Planes {
                width: 1,
                height: 1,
                y: &[y],
                u: &[u],
                v: &[v],
                y_stride: 1,
                uv_stride: 1,
                colors: Colors { bt601: true, full },
            };
            let px = to_bgra(p, false);
            let near = px.iter().zip([b, g, r]).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(near, "{px:?}");
        }
    }

    #[test]
    fn odd_sizes_padding_and_mirrors() {
        // 3 × 3, rows of 4 bytes, the padding being white
        let y = [16, 100, 200, 235, 16, 100, 200, 235, 50, 50, 50, 235];
        let p = Planes {
            width: 3,
            height: 3,
            y: &y,
            u: &[128; 6],
            v: &[128; 6],
            y_stride: 4,
            uv_stride: 3,
            colors: Colors::OURS,
        };
        let grey = |b: &[u8]| {
            b.as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[1])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            grey(&to_bgra(p, false)),
            [0, 98, 214, 0, 98, 214, 40, 40, 40]
        );
        assert_eq!(
            grey(&to_bgra(p, true)),
            [214, 98, 0, 214, 98, 0, 40, 40, 40]
        );
    }

    #[test]
    fn scaling_averages() {
        // black and white columns, halved: grey
        let data: Vec<u8> = (0..8 * 4)
            .flat_map(|i| [if i % 2 == 0 { 0 } else { 255 }; 4])
            .collect();
        let i = i420(&data, 8, 4, Order::Rgba, (4, 2));
        assert_eq!((i.width, i.height), (4, 2));
        // 127.5, rounded up before it becomes a luma
        assert!(i.y.iter().all(|y| *y == 126), "{:?}", i.y);
        // a plain color stays what it is, whatever the ratio
        for to in [(100, 56), (98, 54), (34, 2), (2, 2)] {
            let i = i420(&solid(101, 57, [255; 4]), 101, 57, Order::Rgba, to);
            assert!(i.y.iter().all(|y| *y == 235), "{to:?}");
        }
        // left is left, and top is top
        let data: Vec<u8> = (0..6 * 6)
            .flat_map(|i| [if i % 6 < 3 && i / 6 < 3 { 255 } else { 0 }; 4])
            .collect();
        let i = i420(&data, 6, 6, Order::Rgba, (2, 2));
        assert_eq!(i.y, [235, 16, 16, 16]);
    }

    #[test]
    fn weights_cover_everything_once() {
        for (from, to) in [(7, 3), (1920, 1280), (1080, 720), (5, 4), (4, 4), (3, 2)] {
            let w = weights(from, to);
            assert_eq!(w.len(), to);
            assert!(w.iter().all(|(_, w)| w.iter().sum::<u32>() == 256));
            assert_eq!(w[0].0, 0);
            let (first, last) = w.last().unwrap();
            assert_eq!(first + last.len(), from);
        }
    }

    #[test]
    fn a_converted_picture_shrinks_like_the_original() {
        let rgba: Vec<u8> = (0..40 * 24)
            .flat_map(|i| [(i % 40 * 6) as u8, (i / 40 * 10) as u8, 90, 255])
            .collect();
        let px = Pixels::new(&rgba, 40, 24, 160, Order::Rgba).unwrap();
        let (mut s, mut full) = (Scaler::default(), I420::default());
        s.convert(px, (40, 24), &mut full);
        let (mut direct, mut twice) = (I420::default(), I420::default());
        s.convert(px, (16, 10), &mut direct);
        s.shrink(full.planes(), (16, 10), &mut twice);
        assert_eq!((twice.width, twice.height), (16, 10));
        for (a, b) in [
            (&direct.y, &twice.y),
            (&direct.u, &twice.u),
            (&direct.v, &twice.v),
        ] {
            assert_eq!(a.len(), b.len());
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 3));
        }
    }

    #[test]
    fn sizes_that_fit() {
        let hd = (1280, 720);
        assert_eq!(fit((1920, 1080), hd), hd);
        assert_eq!(fit((640, 480), hd), (640, 480));
        assert_eq!(fit((1920, 1200), hd), (1152, 720));
        assert_eq!(fit((3440, 1440), hd), (1280, 534));
        assert_eq!(fit((1080, 1920), hd), (404, 720));
        assert_eq!(fit((641, 361), hd), (640, 360));
        assert_eq!(fit((10_000, 1), hd), (1280, 2));
        assert_eq!(fit((0, 0), hd), (2, 2));
    }

    #[test]
    fn pictures_with_bytes_missing_are_refused() {
        let ok = |len: usize, w, h, stride| {
            Pixels::new(&vec![0; len], w, h, stride, Order::Rgba).is_some()
        };
        assert!(ok(4 * 4 * 2, 4, 2, 16));
        assert!(ok(20 + 16, 4, 2, 20), "no padding after the last row");
        assert!(!ok(20 + 15, 4, 2, 20));
        assert!(!ok(100, 4, 2, 15));
        assert!(!ok(100, 0, 2, 16));
        assert!(!ok(100, 4, 0, 16));
        assert!(!ok(100, 4, u32::MAX, usize::MAX));
    }
}
