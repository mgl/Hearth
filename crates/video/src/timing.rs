//! When one of our videos needs its next frame: the desktop's encoder threads
//! and the browser's video worker go by it.

use crate::Source;
use std::time::Duration;
use web_time::Instant;

/// A screen that does not change is sent again this often, a few times: what
/// was made in haste gets sharp.
const SHARPEN_EVERY: Duration = Duration::from_millis(150);
const SHARPEN: u32 = 10;
/// Once a frame takes no more than this, there is nothing left to improve.
const SHARP: usize = 200;

/// When a video needs its next frame.
pub struct Timing {
    source: Source,
    last: Instant,
    due: Instant,
    /// Frames left to make of a picture that does not change.
    sharpen: u32,
}

impl Timing {
    pub fn new(source: Source, now: Instant) -> Self {
        Self {
            source,
            last: now,
            due: now,
            sharpen: 0,
        }
    }

    /// How long until a frame may be made.
    pub fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }

    /// `new`: there is something the others have not seen, or asked for.
    pub fn is_time(&self, now: Instant, new: bool) -> bool {
        now >= self.due && (new || self.sharpen > 0 && now >= self.last + SHARPEN_EVERY)
    }

    /// A frame was made, of a picture that was `new` or not: its size and
    /// whether it is a key frame.
    pub fn made(&mut self, now: Instant, fps: u32, new: bool, frame: Option<(usize, bool)>) {
        self.sharpen = match (new, frame) {
            _ if self.source == Source::Camera => 0,
            (true, _) => SHARPEN,
            (false, Some((..=SHARP, false))) => 0,
            (false, _) => self.sharpen.saturating_sub(1),
        };
        // a quarter early will do: pictures do not come at even times
        let interval = Duration::from_secs(1) / fps;
        let late = now.checked_sub(interval).unwrap_or(now);
        self.due = self.due.max(late) + interval * 3 / 4;
        self.last = now;
    }

    /// The encoder is late: no other frame before one's time has passed.
    pub fn put_off(&mut self, now: Instant, fps: u32) {
        self.due = now + Duration::from_secs(1) / fps;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_made_at_their_rate_and_a_still_screen_gets_sharp() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        // ten per second: every 100 ms, or 75 since pictures are not regular
        let mut screen = Timing::new(Source::Screen, t);
        assert!(screen.is_time(t, true) && !screen.is_time(t, false));
        screen.made(t, 10, true, Some((5000, true)));
        assert!(!screen.is_time(at(74), true) && screen.is_time(at(75), true));
        assert!(!screen.is_time(at(149), false) && screen.is_time(at(150), false));
        // one after a long time does not make up for those that were missing
        screen.made(at(1000), 10, true, None);
        assert!(!screen.is_time(at(974), true) && screen.is_time(at(975), true));
        // nothing changes: some more, until they are small
        for n in 1..=u64::from(SHARPEN) {
            let now = at(1000 + 150 * n);
            assert!(screen.is_time(now, false), "{n}");
            screen.made(now, 10, false, Some((SHARP + 1, false)));
        }
        assert!(!screen.is_time(at(9000), false));
        for (frame, over) in [
            (Some((SHARP, false)), true),
            (Some((SHARP + 1, false)), false),
            (Some((SHARP, true)), false),
            (None, false),
        ] {
            let mut screen = Timing::new(Source::Screen, t);
            screen.made(t, 10, true, None);
            screen.made(at(150), 10, false, frame);
            assert_eq!(!screen.is_time(at(300), false), over, "{frame:?}");
        }
        let mut camera = Timing::new(Source::Camera, t);
        camera.made(t, 10, true, None);
        assert!(!camera.is_time(at(9000), false) && camera.is_time(at(9000), true));
    }

    #[test]
    fn a_late_encoder_is_left_alone_for_a_frame() {
        let t = Instant::now();
        let mut camera = Timing::new(Source::Camera, t);
        camera.put_off(t, 10);
        let at = |ms| t + Duration::from_millis(ms);
        assert_eq!(camera.wait(at(60)), Duration::from_millis(40));
        assert_eq!(camera.wait(at(200)), Duration::ZERO);
        assert!(!camera.is_time(at(99), true) && camera.is_time(at(100), true));
    }
}
