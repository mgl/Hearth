//! Frames put back together, in order, from packets that may be lost or come
//! late. Frames need those before them: a missing one is asked for again,
//! and when that takes too long, the sender is asked to start over with a key
//! frame.

use crate::Codec;
use crate::packet::{MAX_ASKED, Piece};
use bytes::Bytes;
use std::collections::BTreeMap;
use std::time::Duration;
use web_time::Instant;

/// How long packets may simply be out of order.
const PATIENCE: Duration = Duration::from_millis(15);
/// Between two requests for the same thing, at least.
const ASK_EVERY: Duration = Duration::from_millis(60);
const REFRESH_EVERY: Duration = Duration::from_millis(400);
/// A frame later than this is given up: a key frame is quicker, or the video
/// too far behind the voice.
const GIVE_UP: Duration = Duration::from_millis(900);
/// Frames asked for again at once, at most: more are lost when the link is
/// too bad for asking to help.
const MAX_AGAIN: usize = 4;
/// Frames, and bytes, waiting for an earlier one.
const MAX_FRAMES: u32 = 90;
const MAX_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub codec: Codec,
    pub key: bool,
    pub number: u32,
    pub time_ms: u32,
    pub data: Vec<u8>,
}

/// What to ask the sender for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// These pieces of a frame; all of them if none is given.
    Again { frame: u32, pieces: Vec<u16> },
    /// A key frame.
    Refresh,
}

/// A frame not complete yet, maybe known only by the ones after it.
struct Partial {
    /// `None` until a piece came.
    known: Option<Known>,
    since: Instant,
    /// When its last piece so far came.
    touched: Instant,
    asked: Option<Instant>,
}

struct Known {
    codec: Codec,
    key: bool,
    time_ms: u32,
    pieces: Vec<Option<Bytes>>,
    missing: usize,
}

impl Partial {
    fn new(now: Instant) -> Self {
        Self {
            known: None,
            since: now,
            touched: now,
            asked: None,
        }
    }
    fn complete(&self) -> bool {
        self.known.as_ref().is_some_and(|k| k.missing == 0)
    }
    fn is_key(&self) -> bool {
        self.known.as_ref().is_some_and(|k| k.key)
    }
}

/// The frames of one source of one member.
#[derive(Default)]
pub struct Receiver {
    /// The next frame to hand over; `None` while waiting for a key frame.
    next: Option<u32>,
    frames: BTreeMap<u32, Partial>,
    bytes: usize,
    /// Since when a key frame is needed, and when it was last asked for.
    refresh_asked: Option<Instant>,
    /// Frames before this one are of no more use.
    floor: u32,
}

impl Receiver {
    /// A piece came.
    pub fn push(&mut self, p: Piece, now: Instant) {
        if p.frame < self.next.unwrap_or(self.floor) {
            return;
        }
        self.expect(p.frame, now);
        let Some(f) = self.frames.get_mut(&p.frame) else {
            return;
        };
        let k = f.known.get_or_insert_with(|| Known {
            codec: p.codec,
            key: p.key,
            time_ms: p.time_ms,
            pieces: vec![None; p.count as usize],
            missing: p.count as usize,
        });
        let same = (k.codec, k.key, k.time_ms) == (p.codec, p.key, p.time_ms);
        if !same || k.pieces.len() != p.count as usize {
            return;
        }
        let slot = &mut k.pieces[p.index as usize];
        if slot.is_none() {
            self.bytes += p.data.len();
            *slot = Some(p.data);
            k.missing -= 1;
            f.touched = now;
        }
        if self.bytes > MAX_BYTES {
            self.start_over();
        }
    }

    /// The sender has sent up to this frame.
    pub fn expect(&mut self, frame: u32, now: Instant) {
        let from = match self.next {
            Some(n) => n,
            // only what comes with or after a key frame is of use
            None => frame.max(self.floor),
        };
        // no frame can follow the last number, so it is not used
        if frame < from || frame == u32::MAX {
            return;
        }
        let last = self.frames.last_key_value().map(|(f, _)| *f);
        // the frames between the last known one and this one are missing
        let first = last.map_or(from, |l| (l + 1).max(from));
        if frame - from >= MAX_FRAMES {
            self.start_over();
            self.floor = frame;
            self.frames.insert(frame, Partial::new(now));
            return;
        }
        for f in first..=frame {
            self.frames.insert(f, Partial::new(now));
        }
        self.frames
            .entry(frame)
            .or_insert_with(|| Partial::new(now));
        // one more than allowed at most: only while waiting for a key frame,
        // which adds them one by one
        if self.frames.len() > MAX_FRAMES as usize
            && let Some((n, f)) = self.frames.pop_first()
        {
            self.forget(&f);
            self.floor = self.floor.max(n + 1);
        }
    }

    fn forget(&mut self, f: &Partial) {
        if let Some(k) = &f.known {
            self.bytes -= k.pieces.iter().flatten().map(Bytes::len).sum::<usize>();
        }
    }

    /// Whether the next frame is known to exist, and is not there.
    pub fn lacking(&self) -> bool {
        match self.next {
            Some(n) => self.frames.contains_key(&n),
            None => self.floor > 0 || !self.frames.is_empty(),
        }
    }

    /// Nothing more can be decoded until a key frame.
    pub fn start_over(&mut self) {
        if let Some(n) = self.next.take() {
            self.floor = self.floor.max(n);
        }
        self.frames.clear();
        self.bytes = 0;
        self.refresh_asked = None;
    }

    /// The next frame to decode, if it is there.
    pub fn take(&mut self) -> Option<Frame> {
        // the latest key frame saves the wait for what is before it
        let key = self
            .frames
            .iter()
            .rev()
            .find(|(_, f)| f.is_key() && f.complete())
            .map(|(n, _)| *n);
        let number = match (key, self.next) {
            (Some(k), _) => k,
            (None, Some(n)) => n,
            (None, None) => return None,
        };
        if !self.frames.get(&number)?.complete() {
            return None;
        }
        let later = self.frames.split_off(&number);
        for f in std::mem::replace(&mut self.frames, later).values() {
            self.forget(f);
        }
        let (_, f) = self.frames.pop_first()?;
        self.forget(&f);
        self.next = Some(number + 1);
        self.refresh_asked = None;
        let k = f.known?;
        Some(Frame {
            codec: k.codec,
            key: k.key,
            number,
            time_ms: k.time_ms,
            data: k.pieces.into_iter().flatten().flatten().collect(),
        })
    }

    /// What to ask for now. `rtt` is the time an answer takes, about.
    pub fn ask(&mut self, now: Instant, rtt: Duration) -> Vec<Ask> {
        let since = |t: Instant| now.saturating_duration_since(t);
        let every = ASK_EVERY.max(rtt * 5 / 4);
        if let Some(n) = self.next {
            if !self
                .frames
                .get(&n)
                .is_some_and(|f| since(f.since) > GIVE_UP)
            {
                return self.ask_missing(now, every);
            }
            self.start_over();
        } else if self.frames.is_empty() && self.floor == 0 {
            return Vec::new(); // not a sign of a video yet
        }
        // a key frame on its way is as good as asked for
        let coming = self
            .frames
            .values()
            .any(|f| f.is_key() && since(f.since) < GIVE_UP);
        if coming {
            return self.ask_missing(now, every);
        }
        if self
            .refresh_asked
            .is_some_and(|t| since(t) < REFRESH_EVERY.max(rtt * 2))
        {
            return Vec::new();
        }
        self.refresh_asked = Some(now);
        vec![Ask::Refresh]
    }

    fn ask_missing(&mut self, now: Instant, every: Duration) -> Vec<Ask> {
        let last = self.frames.last_key_value().map(|(n, _)| *n);
        let waiting = self.next.is_none();
        let mut asks = Vec::new();
        let mut room = MAX_ASKED;
        // without a frame to go on from, only the latest key frame is of use.
        // Otherwise the sender chooses how many requests each of its packets
        // costs us, by starting frames that it never ends
        let most = if waiting { 1 } else { MAX_AGAIN };
        let frames = self.frames.iter_mut();
        let frames: Box<dyn Iterator<Item = _>> = match waiting {
            true => Box::new(frames.rev().filter(|(_, f)| f.is_key()).take(1)),
            false => Box::new(frames),
        };
        for (n, f) in frames {
            let since = |t: Instant| now.saturating_duration_since(t);
            // the pieces of the last frame may still be on their way
            let settled = if Some(*n) == last { f.touched } else { f.since };
            if f.complete()
                || room == 0
                || asks.len() == most
                || waiting && !f.is_key()
                || since(settled) < PATIENCE
                || f.asked.is_some_and(|t| since(t) < every)
            {
                continue;
            }
            let known = f.known.iter().flat_map(|k| k.pieces.iter().enumerate());
            let gone = known.filter(|(_, p)| p.is_none()).map(|(i, _)| i as u16);
            let pieces: Vec<u16> = gone.take(room).collect();
            room -= pieces.len().max(1);
            f.asked = Some(now);
            asks.push(Ask::Again { frame: *n, pieces });
        }
        asks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{PIECE, Source, split};

    const RTT: Duration = Duration::from_millis(40);

    fn frame(n: u32, key: bool, pieces: usize) -> Vec<Piece> {
        let data = vec![n as u8; PIECE * (pieces - 1) + 1];
        let what = (Codec::Hevc, key);
        split(Source::Camera, what, n, n.wrapping_mul(33), data.into()).collect()
    }

    struct Bench {
        r: Receiver,
        now: Instant,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                r: Receiver::default(),
                now: Instant::now(),
            }
        }
        /// With a key frame, 0, already taken.
        fn started() -> Self {
            let mut b = Self::new();
            b.push(&frame(0, true, 1));
            assert_eq!(b.taken(), [0]);
            b
        }
        fn push(&mut self, p: &[Piece]) {
            for p in p {
                self.r.push(p.clone(), self.now);
            }
        }
        fn taken(&mut self) -> Vec<u32> {
            std::iter::from_fn(|| self.r.take())
                .map(|f| f.number)
                .collect()
        }
        fn after(&mut self, ms: u64) -> Vec<Ask> {
            self.now += Duration::from_millis(ms);
            self.r.ask(self.now, RTT)
        }
    }

    fn again(frame: u32, pieces: &[u16]) -> Ask {
        Ask::Again {
            frame,
            pieces: pieces.to_vec(),
        }
    }

    #[test]
    fn frames_come_out_whole_and_in_order() {
        let mut b = Bench::new();
        let mut f0 = frame(0, true, 3);
        f0.reverse();
        b.push(&f0[..2]);
        assert!(b.taken().is_empty());
        b.push(&frame(2, false, 1));
        b.push(&f0[2..]);
        b.push(&f0[2..]); // twice
        let f = b.r.take().unwrap();
        assert_eq!(
            (f.number, f.codec, f.key, f.time_ms, f.data.len()),
            (0, Codec::Hevc, true, 0, 2 * PIECE + 1)
        );
        assert!(b.r.take().is_none(), "2 needs 1");
        b.push(&frame(1, false, 2));
        assert_eq!(b.taken(), [1, 2]);
        assert_eq!(b.r.bytes, 0);
        b.push(&frame(1, false, 2)); // late again
        assert!(b.r.frames.is_empty());
    }

    #[test]
    fn missing_pieces_are_asked_for_until_they_come() {
        let mut b = Bench::started();
        let f1 = frame(1, false, 4);
        b.push(&[f1[0].clone(), f1[2].clone()]);
        assert!(b.after(14).is_empty(), "maybe out of order");
        assert_eq!(b.after(1), [again(1, &[1, 3])]);
        assert!(b.after(59).is_empty(), "the answer takes a while");
        assert_eq!(b.after(1), [again(1, &[1, 3])]);
        b.push(&f1);
        assert_eq!(b.taken(), [1]);
        assert!(b.after(500).is_empty());
        // frames of which nothing came
        b.push(&frame(4, false, 1));
        assert_eq!(b.after(15), [again(2, &[]), again(3, &[])]);
        // the last one, known by what the sender says
        b.push(&frame(2, false, 1));
        b.push(&frame(3, false, 1));
        assert_eq!(b.taken(), [2, 3, 4]);
        b.r.expect(5, b.now);
        assert_eq!(b.after(15), [again(5, &[])]);
    }

    #[test]
    fn the_last_frame_may_still_be_coming() {
        let mut b = Bench::started();
        let (f1, f2) = (frame(1, false, 4), frame(2, false, 4));
        b.push(&f1[..1]);
        assert!(b.after(10).is_empty());
        b.push(&f1[1..2]);
        assert!(b.after(10).is_empty(), "a piece came 10 ms ago");
        b.push(&f2[..1]);
        // no longer the last: nothing of it should come after
        assert_eq!(b.after(0), [again(1, &[2, 3])]);
        assert!(b.after(10).is_empty());
        b.push(&f2[1..2]);
        assert!(b.after(14).is_empty());
        assert_eq!(b.after(1), [again(2, &[2, 3])]);
    }

    #[test]
    fn whether_the_next_frame_is_late() {
        let mut b = Bench::new();
        assert!(!b.r.lacking(), "no video at all");
        b.push(&frame(5, false, 1));
        assert!(b.r.lacking(), "it needs a key frame");
        b.push(&frame(6, true, 1));
        assert_eq!(b.taken(), [6]);
        assert!(!b.r.lacking());
        b.r.expect(7, b.now);
        assert!(b.r.lacking());
        b.r.start_over();
        assert!(b.r.frames.is_empty() && b.r.lacking());
    }

    #[test]
    fn a_slow_answer_is_waited_for() {
        let mut b = Bench::started();
        b.r.expect(1, b.now);
        b.now += PATIENCE;
        assert_eq!(b.r.ask(b.now, Duration::from_millis(400)).len(), 1);
        b.now += Duration::from_millis(499);
        assert!(b.r.ask(b.now, Duration::from_millis(400)).is_empty());
        b.now += Duration::from_millis(1);
        assert_eq!(b.r.ask(b.now, Duration::from_millis(400)).len(), 1);
        // a key frame takes longer
        b.r.start_over();
        for (ms, asks) in [(0, 1), (799, 0), (1, 1)] {
            b.now += Duration::from_millis(ms);
            let got = b.r.ask(b.now, Duration::from_millis(400));
            assert_eq!(got.len(), asks, "{ms}");
        }
    }

    #[test]
    fn who_comes_late_asks_for_a_key_frame() {
        let mut b = Bench::new();
        assert!(b.after(1000).is_empty(), "no video at all");
        b.push(&frame(50, false, 1));
        assert!(b.taken().is_empty());
        assert_eq!(b.after(0), [Ask::Refresh]);
        assert!(b.after(399).is_empty());
        assert_eq!(b.after(1), [Ask::Refresh]);
        // it comes, not whole: what lacks is asked for, and nothing else
        let key = frame(60, true, 3);
        b.push(&key[..2]);
        assert_eq!(b.after(500), [again(60, &[2])]);
        assert_eq!(b.after(399), [again(60, &[2])]);
        assert_eq!(b.after(1), [Ask::Refresh], "after 900 ms");
        b.push(&frame(61, false, 1));
        b.push(&key[2..]);
        assert_eq!(b.taken(), [60, 61]);
    }

    #[test]
    fn a_frame_too_late_is_given_up() {
        let mut b = Bench::started();
        b.push(&frame(2, false, 1));
        assert_eq!(b.after(900), [again(1, &[])]);
        assert_eq!(b.after(1), [Ask::Refresh]);
        b.push(&frame(1, false, 1));
        b.push(&frame(2, false, 1));
        assert!(b.taken().is_empty(), "it is too late");
        b.push(&frame(3, true, 1));
        assert_eq!(b.taken(), [3]);
    }

    #[test]
    fn a_key_frame_skips_what_is_missing() {
        let mut b = Bench::started();
        b.push(&frame(2, false, 1));
        b.push(&frame(3, true, 2));
        b.push(&frame(4, false, 1));
        assert_eq!(b.taken(), [3, 4]);
        assert_eq!(b.r.bytes, 0);
    }

    #[test]
    fn numbers_do_not_start_again() {
        let mut b = Bench::started();
        b.push(&frame(u32::MAX - 1, true, 1));
        assert_eq!(b.taken(), [u32::MAX - 1]);
        for n in [u32::MAX, 0, 5, u32::MAX - 1] {
            b.push(&frame(n, true, 1));
            assert!(b.taken().is_empty(), "{n}");
        }
    }

    #[test]
    fn what_waits_is_bounded() {
        let mut b = Bench::started();
        // a jump far ahead
        b.push(&frame(1 + MAX_FRAMES, false, 1));
        assert_eq!(b.r.frames.len(), 1);
        assert_eq!(b.after(0), [Ask::Refresh]);
        b.push(&frame(u32::MAX - 1, false, 1));
        assert_eq!(b.r.frames.len(), 2, "those between are of no use");
        // as many as allowed, all missing but the last
        let mut b = Bench::started();
        b.push(&frame(MAX_FRAMES, false, 1));
        assert_eq!(b.r.frames.len(), MAX_FRAMES as usize);
        assert_eq!(b.after(15).len(), MAX_AGAIN, "the first ones");
        // nor does who starts many key frames get a request for each
        let mut b = Bench::new();
        for n in 1..=MAX_FRAMES {
            b.push(&frame(n, true, 2)[..1]);
        }
        assert_eq!(b.r.frames.len(), MAX_FRAMES as usize);
        assert_eq!(b.after(15), [again(MAX_FRAMES, &[1])], "the latest");
        assert!(b.after(15).is_empty(), "asked a moment ago");
        // as many bytes as allowed, then one more
        let mut b = Bench::started();
        let mut left = MAX_BYTES;
        for n in 2.. {
            let len = left.min(1000 * PIECE);
            let data = vec![0; len].into();
            b.push(&split(Source::Camera, (Codec::Av1, false), n, 0, data).collect::<Vec<_>>());
            left -= len;
            assert_eq!(b.r.bytes, MAX_BYTES - left);
            if left == 0 {
                break;
            }
        }
        b.push(&frame(20, false, 1));
        assert!(b.r.next.is_none() && b.r.bytes == 0);
        // many large frames that never decode
        let mut b = Bench::started();
        for n in 2..2 + MAX_FRAMES - 1 {
            b.push(&frame(n, false, 200)[1..]);
            assert!(b.r.bytes <= MAX_BYTES);
        }
        assert!(b.r.next.is_none());
        let sum: usize = (b.r.frames.values())
            .filter_map(|f| f.known.as_ref())
            .map(|k| k.pieces.iter().flatten().map(Bytes::len).sum::<usize>())
            .sum();
        assert_eq!(b.r.bytes, sum);
        // waiting for a key frame that does not come
        let mut b = Bench::new();
        for n in 0..500 {
            b.push(&frame(n, false, 1));
            assert!(b.r.frames.len() <= MAX_FRAMES as usize);
        }
        // those dropped do not come back
        b.r.start_over();
        b.push(&frame(499 - MAX_FRAMES, true, 1));
        assert!(b.taken().is_empty());
        b.push(&frame(500 - MAX_FRAMES, true, 1));
        assert_eq!(b.taken(), [500 - MAX_FRAMES]);
        // nor are there more requests than allowed in one packet
        let mut b = Bench::started();
        b.push(&frame(1, false, 300)[299..]);
        b.push(&frame(2, false, 300)[299..]);
        let asks = b.after(15);
        assert!(
            matches!(&asks[..], [Ask::Again { frame: 1, pieces }] if pieces.len() == MAX_ASKED)
        );
    }

    #[test]
    fn pieces_that_contradict_the_others_are_ignored() {
        let mut b = Bench::started();
        b.push(&frame(1, false, 3)[..1]);
        b.push(&frame(1, false, 2)[1..]);
        b.push(&frame(1, true, 3)[1..]);
        assert!(b.taken().is_empty());
        b.push(&frame(1, false, 3)[1..]);
        assert_eq!(b.taken(), [1]);
    }
}
