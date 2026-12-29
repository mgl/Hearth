//! Cameras on Windows and macOS, with what the system has for them.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg(any(windows, target_os = "macos"))]
mod system;

#[cfg(any(windows, target_os = "macos"))]
pub use system::{Capture, camera, cameras};

use super::Format;
use std::cmp::Reverse;

/// One of the ways a camera can work.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mode {
    width: u32,
    height: u32,
    /// At most.
    fps: f64,
    /// Of two that give the same, the lower one is better.
    cost: u8,
}

/// The modes by number, from the best to the worst for what is wanted: first
/// what loses the least of its pixels and of its pictures, then what makes the
/// least of them for nothing.
fn ranked(modes: &[Mode], wanted: Format) -> Vec<usize> {
    let area = |w: u32, h: u32| u64::from(w) * u64::from(h);
    // in thousandths; 29.97 per second is 30
    let part = |has: f64, wants: f64| match has / wants.max(1.) {
        r if r > 0.95 => 1000,
        r => (r.max(0.) * 1000.) as u64,
    };
    let key = |i: &usize| {
        let m = modes[*i];
        let inside = area(m.width.min(wanted.width), m.height.min(wanted.height));
        let pixels = part(inside as f64, area(wanted.width, wanted.height) as f64);
        let kept = pixels * part(m.fps, f64::from(wanted.fps));
        (
            Reverse(kept),
            area(m.width, m.height),
            m.fps.round() as u64,
            m.cost,
        )
    };
    let mut all: Vec<usize> = (0..modes.len()).collect();
    all.sort_by_key(key);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Format = Format {
        width: 1280,
        height: 720,
        fps: 30,
    };

    fn mode(width: u32, height: u32, fps: f64, cost: u8) -> Mode {
        Mode {
            width,
            height,
            fps,
            cost,
        }
    }

    #[test]
    fn a_camera_works_the_way_closest_to_what_is_wanted() {
        // a usual webcam: raw pictures are slow when large
        let all = [
            mode(640, 480, 30., 1),
            mode(1280, 720, 10., 1),
            mode(1920, 1080, 5., 1),
            mode(1920, 1080, 30., 2),
            mode(1280, 720, 60., 2),
            mode(1280, 720, 29.97, 0),
            mode(1280, 720, 30., 2),
        ];
        // the one asked for, cheapest first; then too many pictures, then
        // too many pixels, then too few of either
        assert_eq!(ranked(&all, HD), [5, 6, 4, 3, 0, 1, 2]);
    }

    #[test]
    fn a_picture_of_another_shape_counts_for_what_fits() {
        // 1600 × 600 has as many pixels as wanted, and fewer of use
        let all = [mode(1600, 600, 30., 0), mode(1280, 960, 30., 0)];
        assert_eq!(ranked(&all, HD), [1, 0]);
    }

    #[test]
    fn pixels_and_pictures_weigh_the_same() {
        // a quarter of the pixels, against a third of the pictures
        let all = [mode(640, 360, 30., 0), mode(1280, 720, 10., 0)];
        assert_eq!(ranked(&all, HD), [1, 0]);
    }

    #[test]
    fn a_twentieth_of_the_pictures_is_a_loss() {
        let wanted = Format { fps: 20, ..HD };
        let all = [mode(1280, 720, 19., 0), mode(1280, 720, 20., 0)];
        assert_eq!(ranked(&all, wanted), [1, 0]);
    }

    #[test]
    fn nonsense_comes_last() {
        let all = [
            mode(0, 0, 30., 0),
            mode(1280, 720, f64::NAN, 0),
            mode(320, 240, 15., 0),
        ];
        assert_eq!(ranked(&all, HD)[0], 2);
        assert!(ranked(&[], HD).is_empty());
    }
}
