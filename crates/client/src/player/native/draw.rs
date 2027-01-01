//! The pictures of a video, small enough to show and the right way up.

use crate::video::Picture;
use hearth_video::picture::{Colors, I420, Planes, Scaler, fit, to_bgra};

/// Shown no larger than that, however large the window.
const LARGEST: u32 = 1920;
/// Until the interface says how much room there is.
const FIRST: (u32, u32) = (960, 960);
/// Rooms are rounded up to this, or each step of a window that changes size
/// would count.
const STEP: u32 = 32;

/// A picture that waits for its time.
pub(super) struct Drawn {
    pub at_ms: u64,
    image: I420,
    colors: Colors,
    turned: u16,
}

pub(super) struct Drawing {
    size: (u32, u32),
    turned: u16,
    /// The room there is for the pictures as they are coded.
    room: (u32, u32),
    scaler: Scaler,
}

fn upright((w, h): (u32, u32), turned: u16) -> (u32, u32) {
    match turned {
        90 | 270 => (h, w),
        _ => (w, h),
    }
}

impl Drawing {
    pub fn new(size: (u32, u32), turned: u16) -> Self {
        Self {
            size,
            turned,
            room: FIRST,
            scaler: Scaler::default(),
        }
    }

    /// Of the pictures as they show.
    pub fn size(&self) -> (u32, u32) {
        upright(self.size, self.turned)
    }

    /// The next pictures are for this room, in points of the screen. Whether
    /// they get larger.
    pub fn within(&mut self, room: (u32, u32)) -> bool {
        let side = |n: u32| n.div_ceil(STEP).saturating_mul(STEP).clamp(STEP, LARGEST);
        let before = fit(self.size, self.room);
        self.room = upright((side(room.0), side(room.1)), self.turned);
        fit(self.size, self.room) > before
    }

    pub fn keep(&mut self, p: Planes, at_ms: u64) -> Drawn {
        let to = fit((p.width, p.height), self.room);
        let mut image = I420::default();
        match is_same((p.width, p.height), to) {
            true => copy(p, &mut image),
            false => self.scaler.shrink(p, to, &mut image),
        }
        self.drawn(image, p.colors, at_ms)
    }

    /// The same, without a copy if it fits: `p` may get another one, to be
    /// written over.
    pub fn take(&mut self, p: &mut I420, colors: Colors, at_ms: u64) -> Drawn {
        if fit((p.width, p.height), self.room) == (p.width, p.height) {
            return self.drawn(std::mem::take(p), colors, at_ms);
        }
        let planes = p.planes();
        self.keep(Planes { colors, ..planes }, at_ms)
    }

    fn drawn(&self, image: I420, colors: Colors, at_ms: u64) -> Drawn {
        Drawn {
            at_ms,
            image,
            colors,
            turned: self.turned,
        }
    }
}

/// Whether nothing is to shrink: a last column or line alone is left out.
fn is_same((w, h): (u32, u32), to: (u32, u32)) -> bool {
    to == (w & !1, h & !1)
}

/// Without the padding, nor the last column or line if it is alone.
fn copy(p: Planes, to: &mut I420) {
    let (w, h) = (p.width as usize & !1, p.height as usize & !1);
    (to.width, to.height) = (w as u32, h as u32);
    for (from, stride, to, w, h) in [
        (p.y, p.y_stride, &mut to.y, w, h),
        (p.u, p.uv_stride, &mut to.u, w / 2, h / 2),
        (p.v, p.uv_stride, &mut to.v, w / 2, h / 2),
    ] {
        to.clear();
        from.chunks(stride.max(1))
            .take(h)
            .for_each(|line| to.extend_from_slice(&line[..w]));
    }
}

impl Drawn {
    pub fn picture(&self) -> Picture {
        let planes = Planes {
            colors: self.colors,
            ..self.image.planes()
        };
        let bgra = to_bgra(planes, false);
        let (w, h) = (self.image.width, self.image.height);
        let (width, height) = upright((w, h), self.turned);
        Picture {
            width,
            height,
            bgra: turn(bgra, w as usize, self.turned),
        }
    }
}

/// `w` pixels wide before.
fn turn(bgra: Vec<u8>, w: usize, degrees: u16) -> Vec<u8> {
    let pixels = bgra.as_chunks::<4>().0;
    let h = pixels.len() / w.max(1);
    let turned: Vec<[u8; 4]> = match degrees {
        90 => (0..w)
            .flat_map(|x| (0..h).rev().map(move |y| pixels[y * w + x]))
            .collect(),
        180 => pixels.iter().rev().copied().collect(),
        270 => (0..w)
            .rev()
            .flat_map(|x| (0..h).map(move |y| pixels[y * w + x]))
            .collect(),
        _ => return bgra,
    };
    turned.into_flattened()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_turned_clockwise() {
        // 1 2 3
        // 4 5 6
        let from: Vec<u8> = (1..=6).flat_map(|n| [n; 4]).collect();
        let turned = |degrees| -> Vec<u8> {
            let t = turn(from.clone(), 3, degrees);
            t.iter().step_by(4).copied().collect()
        };
        assert_eq!(turned(0), [1, 2, 3, 4, 5, 6]);
        assert_eq!(turned(90), [4, 1, 5, 2, 6, 3]);
        assert_eq!(turned(180), [6, 5, 4, 3, 2, 1]);
        assert_eq!(turned(270), [3, 6, 2, 5, 1, 4]);
    }

    #[test]
    fn a_picture_loses_its_padding_and_what_is_too_large() {
        let gray = |width: u32, height: u32| {
            let stride = width as usize + 3;
            let y = vec![126; stride * height as usize];
            let c = vec![128; stride * height as usize];
            let mut d = Drawing::new((width, height), 90);
            assert!(d.within((1270, 1270)));
            let planes = Planes {
                width,
                height,
                y: &y,
                u: &c,
                v: &c,
                y_stride: stride,
                uv_stride: stride,
                colors: Colors::OURS,
            };
            let drawn = d.keep(planes, 7);
            assert_eq!(drawn.at_ms, 7);
            let p = drawn.picture();
            assert_eq!(p.bgra.len() as u32, p.width * p.height * 4);
            assert!(
                p.bgra
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| { p[..3].iter().all(|c| c.abs_diff(128) < 2) && p[3] == 255 })
            );
            (d.size(), (p.width, p.height))
        };
        assert_eq!(gray(2560, 640), ((640, 2560), (320, 1280)));
        assert_eq!(gray(1281, 1001), ((1001, 1281), (1000, 1280)));
    }

    /// 65 by 49, one column of two and one line of two light, with more lines
    /// of colors than it needs.
    fn stripes(lines: bool, colors: Colors, keep: impl FnOnce(Planes) -> Drawn) -> Drawn {
        let y: Vec<u8> = (0..65 * 49)
            .map(|i| if lines { i / 65 } else { i % 65 })
            .map(|n| if n % 2 == 0 { 40 } else { 200 })
            .collect();
        keep(Planes {
            width: 65,
            height: 49,
            y: &y,
            u: &[128; 33 * 60],
            v: &[128; 33 * 60],
            y_stride: 65,
            uv_stride: 33,
            colors,
        })
    }

    #[test]
    fn a_picture_that_fits_is_copied_as_it_is() {
        for lines in [false, true] {
            let mut d = Drawing::new((65, 49), 0);
            let drawn = stripes(lines, Colors::OURS, |p| d.keep(p, 0));
            let p = &drawn.image;
            assert_eq!((p.width, p.height), (64, 48));
            assert_eq!([p.y.len(), p.u.len(), p.v.len()], [3072, 768, 768]);
            assert!(p.y.iter().all(|y| [40, 200].contains(y)), "not mixed");
        }
    }

    #[test]
    fn only_a_side_alone_is_left_out() {
        for (size, to, same) in [
            ((64, 48), (64, 48), true),
            ((65, 49), (64, 48), true),
            ((65, 48), (64, 48), true),
            ((66, 48), (64, 48), false),
            ((64, 50), (64, 48), false),
        ] {
            assert_eq!(is_same(size, to), same, "{size:?}");
        }
    }

    #[test]
    fn a_picture_keeps_its_colors() {
        let full = Colors {
            full: true,
            ..Colors::OURS
        };
        let mut lights = Vec::new();
        for colors in [Colors::OURS, full] {
            let mut p = I420 {
                width: 96,
                height: 64,
                y: vec![40; 96 * 64],
                u: vec![128; 48 * 32],
                v: vec![128; 48 * 32],
            };
            let mut d = Drawing::new((96, 64), 0);
            d.within((32, 32));
            lights.push(d.take(&mut p, colors, 0).picture().bgra[0]);
            d.within((96, 96));
            lights.push(d.take(&mut p, colors, 0).picture().bgra[0]);
        }
        assert_eq!(lights[..2], [28, 28]);
        assert_eq!(lights[2..], [40, 40]);
    }

    #[test]
    fn a_picture_is_as_large_as_its_room() {
        let made = |turned, room| {
            let mut d = Drawing::new((1920, 1080), turned);
            let larger = d.within(room);
            assert!(!d.within(room), "the same");
            let mut p = I420 {
                width: 1920,
                height: 1080,
                y: vec![126; 1920 * 1080],
                u: vec![128; 960 * 540],
                v: vec![128; 960 * 540],
            };
            let kept = d.take(&mut p, Colors::OURS, 0);
            assert_eq!(p.y.is_empty(), room.0 > 1920, "moved, not copied");
            let p = kept.picture();
            (larger, p.width, p.height)
        };
        assert_eq!(made(0, (470, 5000)), (false, 480, 270));
        assert_eq!(made(90, (470, 5000)), (false, 480, 852));
        assert_eq!(made(0, (1500, 700)), (true, 1250, 704));
        assert_eq!(made(0, (9000, 9000)), (true, 1920, 1080));
        assert_eq!(made(0, (0, 0)), (false, 32, 18));
    }
}
