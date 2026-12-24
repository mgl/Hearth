//! Between a capture and an encoder, which go at their own pace.

use super::Raw;
use crate::picture::{I420, Pixels, Scaler, fit};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Default)]
struct State {
    /// Most pixels the encoder wants.
    max: (u32, u32),
    /// Not taken yet.
    latest: Option<I420>,
    /// Given back by the encoder, to write the next one in.
    spare: Option<I420>,
    ended: Option<String>,
}

/// Holds the latest picture, scaled to what the encoder wants.
pub struct Slot {
    state: Mutex<State>,
    changed: Condvar,
    work: Mutex<(Scaler, Vec<u8>)>,
}

pub enum Taken {
    Picture(I420),
    /// None came in time.
    Nothing,
    /// None will: the device or the window is gone, or the capture was
    /// stopped by the system.
    Ended(String),
}

impl Slot {
    pub fn new(max: (u32, u32)) -> Self {
        Self {
            state: Mutex::new(State {
                max,
                ..State::default()
            }),
            changed: Condvar::new(),
            work: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_max(&self, max: (u32, u32)) {
        self.state().max = max;
    }

    /// A new picture; the one before is dropped if it was not taken.
    pub fn put(&self, px: Pixels) {
        let mut work = self.work.lock().unwrap_or_else(|e| e.into_inner());
        self.put_with(&mut work.0, px);
    }

    fn put_with(&self, scaler: &mut Scaler, px: Pixels) {
        let (max, spare) = {
            let mut s = self.state();
            (s.max, s.spare.take())
        };
        let mut out = spare.unwrap_or_default();
        scaler.convert(px, fit((px.width, px.height), max), &mut out);
        let mut s = self.state();
        s.spare = s.latest.replace(out);
        drop(s);
        self.changed.notify_all();
    }

    /// The same, in one of the layouts of cameras. False if it is not sound.
    pub fn put_raw(&self, raw: Raw) -> bool {
        let mut work = self.work.lock().unwrap_or_else(|e| e.into_inner());
        let (scaler, rgba) = &mut *work;
        let Some(px) = raw.pixels(rgba) else {
            return false;
        };
        self.put_with(scaler, px);
        true
    }

    pub fn end(&self, why: impl Into<String>) {
        self.state().ended.get_or_insert(why.into());
        self.changed.notify_all();
    }

    pub fn take(&self, wait: Duration) -> Taken {
        let nothing_yet = |s: &mut State| s.latest.is_none() && s.ended.is_none();
        let (mut s, _) = self
            .changed
            .wait_timeout_while(self.state(), wait, nothing_yet)
            .unwrap_or_else(|e| e.into_inner());
        match (s.latest.take(), &s.ended) {
            (Some(p), _) => Taken::Picture(p),
            (None, Some(why)) => Taken::Ended(why.clone()),
            (None, None) => Taken::Nothing,
        }
    }

    pub fn give_back(&self, p: I420) {
        self.state().spare = Some(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Layout;
    use crate::picture::Order;
    use std::time::Instant;

    #[test]
    fn the_latest_picture_at_the_size_wanted_then_the_end() {
        let slot = Slot::new((8, 8));
        let soon = Duration::from_millis(1);
        assert!(matches!(slot.take(soon), Taken::Nothing));
        let put = |w: u32, h: u32, grey: u8| {
            let data = vec![grey; (w * h * 4) as usize];
            slot.put(Pixels::new(&data, w, h, w as usize * 4, Order::Rgba).unwrap());
        };
        put(4, 4, 0);
        put(32, 16, 255);
        let Taken::Picture(p) = slot.take(soon) else {
            panic!("there was one")
        };
        assert_eq!((p.width, p.height, p.y[0]), (8, 4, 235));
        slot.give_back(p);
        assert!(matches!(slot.take(soon), Taken::Nothing), "taken");
        slot.set_max((4, 4));
        put(32, 16, 0);
        slot.end("unplugged");
        slot.end("again");
        let Taken::Picture(p) = slot.take(soon) else {
            panic!("the last one comes first")
        };
        assert_eq!((p.width, p.height, p.y.len()), (4, 2, 8));
        assert!(matches!(slot.take(soon), Taken::Ended(why) if why == "unplugged"));
    }

    #[test]
    fn pictures_of_cameras_and_no_wait_once_there_is_something() {
        let slot = Slot::new((8, 8));
        let raw = |data| Raw {
            layout: Layout::Rgb,
            data,
            width: 2,
            height: 2,
            stride: 6,
        };
        assert!(!slot.put_raw(raw(&[255; 11])), "a byte is missing");
        assert!(slot.put_raw(raw(&[255; 12])));
        let (start, long) = (Instant::now(), Duration::from_secs(10));
        let Taken::Picture(p) = slot.take(long) else {
            panic!("there was one")
        };
        assert_eq!((p.width, p.height, &p.y[..]), (2, 2, &[235; 4][..]));
        assert!(slot.state().spare.is_none());
        slot.give_back(p);
        assert!(slot.state().spare.is_some(), "to write the next one in");
        slot.end("unplugged");
        assert!(matches!(slot.take(long), Taken::Ended(_)));
        assert!(start.elapsed() < long);
    }
}
