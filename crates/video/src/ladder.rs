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
/// A screen that shows a film or a game: movement comes first.
const MOVING_SCREEN: Steps = [
    step(0, 640, 360, 15),
    step(400_000, 960, 540, 24),
    step(900_000, 1280, 720, 30),
    step(2_200_000, 1920, 1080, 30),
];

/// The largest format of a source, and the most frames: what to capture.
pub fn largest(source: Source) -> Format {
    let most = steps(source, false)[3].1;
    let fps = most.fps.max(steps(source, true)[3].1.fps);
    Format { fps, ..most }
}

fn steps(source: Source, smooth: bool) -> &'static Steps {
    match source {
        Source::Camera => &CAMERA,
        Source::Screen if smooth => &MOVING_SCREEN,
        Source::Screen => &SCREEN,
    }
}

/// A step up waits this long with a rate comfortably above what it takes,
/// since each change costs a key frame. A step down is taken at once.
const UP_AFTER: Duration = Duration::from_secs(4);
/// Frames over which the encoder is timed.
const TIMED: u32 = 30;
/// A step that took too long to encode is tried again after this long, then
/// twice as long each time that it does again, up to `LONGEST_AWAY`.
const AWAY: Duration = Duration::from_secs(30);
const LONGEST_AWAY: Duration = Duration::from_secs(480);

/// A step that took too long to encode.
#[derive(Clone, Copy)]
struct Away {
    until: Instant,
    lasting: Duration,
}

/// What the processor showed it can do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Processor {
    Fine,
    TooSlow,
    /// It was too slow, and the card took over.
    Relieved,
}

pub struct Ladder {
    source: Source,
    /// Movement comes before what is written, on a screen.
    smooth: bool,
    at: usize,
    /// The steps this machine did not encode in time.
    away: [Option<Away>; 4],
    processor: Processor,
    up_since: Option<Instant>,
    /// Frames encoded at this step, and the time they took.
    timed: (u32, Duration),
}

impl Ladder {
    pub fn new(source: Source, smooth: bool, bps: u32) -> Self {
        let mut l = Self {
            source,
            smooth,
            at: 0,
            away: [None; 4],
            processor: Processor::Fine,
            up_since: None,
            timed: Default::default(),
        };
        l.at = l.fitting(bps);
        l
    }

    pub fn format(&self) -> Format {
        steps(self.source, self.smooth)[self.at].1
    }

    /// Whether movement comes first may change while it is shown: whether the
    /// format does.
    pub fn set_smooth(&mut self, smooth: bool, bps: u32) -> bool {
        let before = self.format();
        if self.smooth != smooth {
            *self = Self::new(self.source, smooth, bps);
        }
        self.format() != before
    }

    fn fitting(&self, bps: u32) -> usize {
        let fits = |(min, _): &(u32, Format)| *min <= bps;
        steps(self.source, self.smooth)
            .iter()
            .rposition(fits)
            .unwrap_or(0)
    }

    /// The highest step below those to stay away from.
    fn top(&self, now: Instant) -> usize {
        let away = |a: &Option<Away>| a.is_some_and(|a| now < a.until);
        self.away.iter().position(away).map_or(3, |at| at - 1)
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
        if self.fitting(bps / 6 * 5).min(self.top(now)) <= self.at {
            self.up_since = None;
            return false;
        }
        let since = *self.up_since.get_or_insert(now);
        now.duration_since(since) >= UP_AFTER && self.move_to(self.at + 1)
    }

    /// Whether the processor was too slow for a format: from then on, the card
    /// is worth it for any.
    pub fn processor_too_slow(&self) -> bool {
        self.processor != Processor::Fine
    }

    /// A frame took `spent` to encode, on the card or on the processor:
    /// whether the format changes, because they take most of the time there is.
    pub fn encoded(&mut self, spent: Duration, card: bool, now: Instant) -> bool {
        if card && self.processor == Processor::TooSlow {
            // what the processor could not do says nothing of the card
            self.processor = Processor::Relieved;
            self.away = [None; 4];
            self.timed = Default::default();
        }
        self.timed.0 += 1;
        self.timed.1 += spent;
        if self.timed.0 < TIMED {
            return false;
        }
        let (n, total) = std::mem::take(&mut self.timed);
        if total * self.format().fps / n < Duration::from_millis(700) || self.at == 0 {
            return false;
        }
        if !card && self.processor == Processor::Fine {
            self.processor = Processor::TooSlow;
        }
        self.stay_away(now);
        self.move_to(self.at - 1)
    }

    fn stay_away(&mut self, now: Instant) {
        let lasting = match self.away[self.at] {
            // it went well for as long as it was avoided
            Some(a) if now >= a.until + a.lasting => AWAY,
            Some(a) => (a.lasting * 2).min(LONGEST_AWAY),
            None => AWAY,
        };
        let until = now + lasting;
        self.away[self.at] = Some(Away { until, lasting });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_down_at_once_and_up_after_a_while() {
        let t = Instant::now();
        let secs = |s: u64| t + Duration::from_secs(s);
        let mut l = Ladder::new(Source::Camera, false, 500_000);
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
    }

    #[test]
    fn a_screen_is_sharp_or_smooth() {
        let get = |f: Format| (f.height, f.fps);
        let mut l = Ladder::new(Source::Screen, false, 1_000_000);
        assert_eq!(get(l.format()), (1080, 15));
        assert!(!l.set_smooth(false, 1_000_000));
        assert!(l.set_smooth(true, 1_000_000));
        assert_eq!(get(l.format()), (720, 30));
        assert!(!l.set_smooth(true, 1_000_000));
        assert!(l.set_smooth(false, 1_000_000));
        assert_eq!(get(l.format()), (1080, 15));
        // enough is captured for both
        let most = largest(Source::Screen);
        assert_eq!((most.width, get(most)), (2560, (1440, 30)));
        // a camera moves anyway
        let mut l = Ladder::new(Source::Camera, false, 1_000_000);
        assert!(!l.set_smooth(true, 1_000_000));
    }

    /// Encodes `TIMED` frames, each in so many µs: how many changed the format.
    fn run(l: &mut Ladder, us: u64, card: bool, now: Instant) -> usize {
        (0..TIMED)
            .filter(|_| l.encoded(Duration::from_micros(us), card, now))
            .count()
    }

    /// Seconds from `from` until the format changes, with a good rate.
    fn up_after(l: &mut Ladder, from: Instant) -> Option<u64> {
        (0..1000).find(|s| l.rate(4_000_000, from + Duration::from_secs(*s)))
    }

    #[test]
    fn a_slow_machine_gets_a_smaller_picture() {
        let t = Instant::now();
        let mut l = Ladder::new(Source::Camera, false, 4_000_000);
        // 30 frames per second: 23.3 ms each is 70 %
        assert_eq!(run(&mut l, 23_000, false, t), 0);
        assert!(!l.processor_too_slow());
        // exactly 70 % is too much
        assert!((1..TIMED).all(|_| !l.encoded(Duration::from_millis(23), false, t)));
        assert!(l.encoded(Duration::from_millis(33), false, t));
        assert!(l.processor_too_slow());
        assert_eq!(l.format().height, 540);
        let mut other = Ladder::new(Source::Camera, false, 4_000_000);
        let changes = run(&mut other, 24_000, false, t);
        assert_eq!(changes, 1, "once in {TIMED} frames");
        let mut l = Ladder::new(Source::Camera, false, 0);
        assert_eq!(run(&mut l, 500_000, false, t), 0, "nothing smaller");
    }

    #[test]
    fn a_step_too_slow_is_tried_again_less_and_less_often() {
        let mut now = Instant::now();
        let mut l = Ladder::new(Source::Camera, false, 4_000_000);
        for away in [30, 60, 120, 240, 480, 480] {
            assert_eq!(run(&mut l, 30_000, false, now), 1);
            assert_eq!(l.format().height, 540);
            // then as long as for any step up
            assert_eq!(up_after(&mut l, now), Some(away + 4));
            now += Duration::from_secs(away + 4);
            assert_eq!(l.format().height, 720);
        }
        // it goes well for long enough: the next time is a first one
        now += Duration::from_secs(480);
        assert_eq!(run(&mut l, 30_000, false, now), 1);
        assert_eq!(up_after(&mut l, now), Some(34));
    }

    #[test]
    fn nothing_above_a_step_too_slow_is_tried() {
        let t = Instant::now();
        let secs = |s: u64| t + Duration::from_secs(s);
        let mut l = Ladder::new(Source::Camera, false, 4_000_000);
        run(&mut l, 30_000, false, t);
        run(&mut l, 30_000, false, secs(20));
        assert_eq!(l.format().height, 360);
        // 720p may be tried from 30 s on, but 540p only from 50 s on
        assert_eq!(up_after(&mut l, secs(20)), Some(34));
        assert_eq!(l.format().height, 540);
        assert_eq!(up_after(&mut l, secs(54)), Some(4));
        assert_eq!(l.format().height, 720);
    }

    #[test]
    fn the_card_starts_afresh_after_the_processor() {
        let t = Instant::now();
        let mut l = Ladder::new(Source::Camera, false, 4_000_000);
        run(&mut l, 30_000, false, t);
        run(&mut l, 30_000, false, t);
        assert_eq!(l.format().height, 360);
        assert_eq!(run(&mut l, 1_000, true, t), 0);
        assert!(l.processor_too_slow(), "the card goes on");
        assert_eq!(up_after(&mut l, t), Some(4));
        assert_eq!(up_after(&mut l, t), Some(4));
        assert_eq!(l.format().height, 720);
        // what the card cannot do counts as well
        assert_eq!(run(&mut l, 30_000, true, t), 1);
        assert_eq!(run(&mut l, 1_000, true, t), 0);
        assert_eq!(up_after(&mut l, t), Some(34));
    }

    #[test]
    fn a_slow_card_says_nothing_of_the_processor() {
        let mut l = Ladder::new(Source::Camera, false, 4_000_000);
        assert_eq!(run(&mut l, 30_000, true, Instant::now()), 1);
        assert!(!l.processor_too_slow());
    }
}
