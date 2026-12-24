//! The size and frame rate of a video, from the bit rate there is for it and
//! what this machine can encode.

use crate::Source;
use std::time::Duration;
use web_time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// Most pixels each way; the picture keeps its proportions.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Each step and the bit rate it takes, b/s: a camera needs movement, a
/// screen needs to be read.
type Steps = [(u32, Format); 4];
const fn step(bps: u32, width: u32, height: u32, fps: u32) -> (u32, Format) {
    (bps, Format { width, height, fps })
}
const CAMERA: Steps = [
    step(0, 320, 180, 15),
    step(180_000, 640, 360, 24),
    step(450_000, 960, 540, 30),
    step(900_000, 1280, 720, 30),
];
const SCREEN: Steps = [
    step(0, 1280, 720, 5),
    step(250_000, 1920, 1080, 8),
    step(700_000, 1920, 1080, 15),
    step(1_800_000, 2560, 1440, 24),
];

/// The largest format of a source: what to capture.
pub fn largest(source: Source) -> Format {
    steps(source)[3].1
}

fn steps(source: Source) -> &'static Steps {
    match source {
        Source::Camera => &CAMERA,
        Source::Screen => &SCREEN,
    }
}

/// A step up waits this long with a rate comfortably above what it takes,
/// since each change costs a key frame. A step down is taken at once.
const UP_AFTER: Duration = Duration::from_secs(4);
/// Frames over which the encoder is timed.
const TIMED: u32 = 30;

pub struct Ladder {
    source: Source,
    at: usize,
    /// The highest step this machine encodes in time.
    top: usize,
    up_since: Option<Instant>,
    /// Frames encoded at this step, and the time they took.
    timed: (u32, Duration),
}

impl Ladder {
    pub fn new(source: Source, bps: u32) -> Self {
        let mut l = Self {
            source,
            at: 0,
            top: 3,
            up_since: None,
            timed: Default::default(),
        };
        l.at = l.fitting(bps);
        l
    }

    pub fn format(&self) -> Format {
        steps(self.source)[self.at].1
    }

    fn fitting(&self, bps: u32) -> usize {
        let fits = |(min, _): &(u32, Format)| *min <= bps;
        steps(self.source)
            .iter()
            .rposition(fits)
            .unwrap_or(0)
            .min(self.top)
    }

    fn move_to(&mut self, at: usize) -> bool {
        let moved = at != self.at;
        self.at = at;
        self.up_since = None;
        if moved {
            self.timed = Default::default();
        }
        moved
    }

    /// The rate is now `bps`: whether the format changes.
    pub fn rate(&mut self, bps: u32, now: Instant) -> bool {
        let fits = self.fitting(bps);
        if fits < self.at {
            return self.move_to(fits);
        }
        if self.fitting(bps / 6 * 5) <= self.at {
            self.up_since = None;
            return false;
        }
        let since = *self.up_since.get_or_insert(now);
        now.duration_since(since) >= UP_AFTER && self.move_to(self.at + 1)
    }

    /// A frame took `spent` to encode: whether the format changes, because
    /// they take most of the time there is.
    pub fn encoded(&mut self, spent: Duration) -> bool {
        self.timed.0 += 1;
        self.timed.1 += spent;
        if self.timed.0 < TIMED {
            return false;
        }
        let (n, total) = std::mem::take(&mut self.timed);
        if total * self.format().fps / n < Duration::from_millis(700) || self.at == 0 {
            return false;
        }
        self.top = self.at - 1;
        self.move_to(self.top)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_down_at_once_and_up_after_a_while() {
        let t = Instant::now();
        let secs = |s: u64| t + Duration::from_secs(s);
        let mut l = Ladder::new(Source::Camera, 500_000);
        assert_eq!(l.format().height, 540);
        assert!(!l.rate(450_000, t));
        assert!(l.rate(449_999, t));
        assert_eq!(l.format().height, 360);
        // just enough is not comfortable
        assert!(!l.rate(500_000, t));
        assert!(!l.rate(500_000, secs(10)));
        assert!(!l.rate(2_000_000, secs(10)));
        assert!(!l.rate(500_000, secs(12)), "not for long enough");
        assert!(!l.rate(2_000_000, secs(13)));
        assert!(!l.rate(2_000_000, secs(16)));
        assert!(l.rate(2_000_000, secs(17)));
        assert_eq!(l.format().height, 540, "a step at a time");
        assert!(l.rate(0, secs(17)));
        assert_eq!(l.format().height, 180);
        assert_eq!(
            Ladder::new(Source::Screen, u32::MAX).format(),
            largest(Source::Screen)
        );
    }

    #[test]
    fn a_slow_machine_gets_a_smaller_picture_for_good() {
        let t = Instant::now();
        let mut l = Ladder::new(Source::Camera, 4_000_000);
        // 30 frames per second: 23.3 ms each is 70 %
        let run = |l: &mut Ladder, us: u64| {
            (0..TIMED)
                .filter(|_| l.encoded(Duration::from_micros(us)))
                .count()
        };
        assert_eq!(run(&mut l, 23_000), 0);
        // exactly 70 % is too much
        assert!((1..TIMED).all(|_| !l.encoded(Duration::from_millis(23))));
        assert!(l.encoded(Duration::from_millis(33)));
        let mut other = Ladder::new(Source::Camera, 4_000_000);
        assert_eq!(run(&mut other, 24_000), 1, "once in {TIMED} frames");
        assert_eq!(l.format().height, 540);
        assert!(!l.rate(4_000_000, t));
        assert!(!l.rate(4_000_000, t + Duration::from_secs(60)));
        let mut l = Ladder::new(Source::Camera, 0);
        assert_eq!(run(&mut l, 500_000), 0, "nothing smaller");
    }
}
