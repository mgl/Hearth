//! The videos of files, decoded by the graphics card.
//!
//! A frame of a call makes its picture at once. In a file, a frame may be made
//! from one that shows after it: the pictures come when they can.

use super::decode::start;
use super::{FRAMES, KEY_AT, LIKE, likeness, nal, platform, scene};
use crate::Codec;
use crate::codec::{Encoder, MAX_PIXELS};
use crate::picture::{Colors, I420};
use std::sync::Arc;

/// One way to decode a file with a card, one size of picture.
pub trait DecodeFilm {
    /// A frame, and when its picture shows, in ms.
    fn give(&mut self, frame: &[u8], at: u64) -> Result<(), String>;
    /// When the next picture that is ready shows; they come in any order. The
    /// one before is gone.
    fn next(&mut self) -> Result<Option<u64>, String>;
    /// That picture: it takes time, so only if it is of use.
    fn copy(&mut self, to: &mut I420) -> Result<(), String>;
    /// No frame follows: all its pictures can be taken.
    fn finish(&mut self) -> Result<(), String>;
    /// Forget them. A key frame follows.
    fn clear(&mut self) -> Result<(), String>;
}

pub type OpenFilm =
    Arc<dyn Fn(&super::Sequence) -> Result<Box<dyn DecodeFilm>, String> + Send + Sync>;

/// The decoders of this machine's cards, by name, the best first.
pub fn film_decoders(codec: Codec) -> Vec<(String, OpenFilm)> {
    platform::films(codec)
}

/// The [`scene`]s, with frames made from later ones: see the example `scene`.
const FILM_HEVC: &[u8] = include_bytes!("film.h265");
const FILM_H264: &[u8] = include_bytes!("film.h264");
/// Which picture each of their frames makes.
const ORDER: [u32; FRAMES as usize] = [0, 3, 1, 2, 5, 4, 6, 9, 7, 8];
/// How long a picture shows, in ms.
const EVERY: u64 = 40;

/// Decodes the video of a file with a card, from a key frame on.
pub struct Film {
    codec: Codec,
    open: OpenFilm,
    decoder: Option<(Box<dyn DecodeFilm>, super::Sequence)>,
    picture: I420,
}

/// Gets a picture, which it may keep, its colors, and when it shows.
pub type ShowFilm<'a> = &'a mut dyn FnMut(&mut I420, Colors, u64);
/// Whether the picture of that time is of use.
pub type Wanted<'a> = &'a mut dyn FnMut(u64) -> bool;

impl Film {
    pub fn new(codec: Codec, open: OpenFilm) -> Self {
        Self {
            codec,
            open,
            decoder: None,
            picture: I420::default(),
        }
    }

    /// Decode a frame whose picture shows at `at` ms. After an error, the
    /// video is not for this card.
    pub fn decode(
        &mut self,
        frame: &[u8],
        at: u64,
        wanted: Wanted,
        show: ShowFilm,
    ) -> Result<(), String> {
        if let Some(s) = start(self.codec, frame)
            && self.decoder.as_ref().is_none_or(|(_, before)| *before != s)
        {
            self.finish(wanted, show)?;
            if !fits(s.width, s.height) {
                return Err(format!("{}x{} is not for a card", s.width, s.height));
            }
            // the one before first: a card has room for so many
            self.decoder = None;
            self.decoder = Some(((self.open)(&s)?, s));
        }
        let (decoder, _) = self.decoder.as_mut().ok_or("it starts with no key frame")?;
        decoder.give(frame, at)?;
        self.take(wanted, show)
    }

    /// The pictures it still holds. A key frame may follow.
    pub fn finish(&mut self, wanted: Wanted, show: ShowFilm) -> Result<(), String> {
        if let Some((decoder, _)) = &mut self.decoder {
            decoder.finish()?;
            self.take(wanted, show)?;
        }
        Ok(())
    }

    /// Go on from another key frame.
    pub fn clear(&mut self) {
        let cleared = self.decoder.as_mut().map(|(d, _)| d.clear());
        if let Some(Err(e)) = cleared {
            tracing::debug!("video: the card starts over: {e}");
            self.decoder = None;
        }
    }

    fn take(&mut self, wanted: Wanted, show: ShowFilm) -> Result<(), String> {
        let Some((decoder, s)) = &mut self.decoder else {
            return Ok(());
        };
        while let Some(at) = decoder.next()? {
            if !wanted(at) {
                continue;
            }
            decoder.copy(&mut self.picture)?;
            if (self.picture.width, self.picture.height) != (s.width, s.height) {
                return Err("another size".into());
            }
            show(&mut self.picture, s.colors, at);
        }
        Ok(())
    }
}

/// Whether a card takes pictures of this size: even sides, and not too many
/// points.
fn fits(w: u32, h: u32) -> bool {
    let points = u64::from(w) * u64::from(h);
    w.is_multiple_of(2) && h.is_multiple_of(2) && points <= u64::from(MAX_PIXELS)
}

/// The frames of the samples, and which picture each makes.
fn frames(codec: Codec) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let file = match codec {
        Codec::Av1 => {
            let mut encoder = Encoder::new(super::CHECKED)?;
            let frame = |n| {
                let made = encoder.encode(&scene(n), n == KEY_AT)?;
                Ok((n, made.ok_or("our encoder skipped a frame")?.0))
            };
            return (0..FRAMES).map(frame).collect();
        }
        Codec::Hevc => FILM_HEVC,
        Codec::H264 => FILM_H264,
    };
    Ok(ORDER.into_iter().zip(nal::frames(codec, file)).collect())
}

/// Whether the card makes each picture once, the right one at its time, from
/// the first key frame and, after a search, from another.
pub fn check_film(codec: Codec, open: &OpenFilm) -> Result<(), String> {
    let frames = frames(codec)?;
    let mut film = Film::new(codec, open.clone());
    for from in [0, KEY_AT] {
        film.clear();
        let mut seen = Vec::new();
        let mut show = |p: &mut I420, _, at: u64| {
            let n = (at / EVERY) as u32;
            // a wrong time may be any
            let is = scene(n.min(FRAMES));
            seen.push((n, likeness(&is, p.planes())));
        };
        for (n, frame) in &frames[from as usize..] {
            film.decode(frame, u64::from(*n) * EVERY, &mut |_| true, &mut show)?;
        }
        film.finish(&mut |_| true, &mut show)?;
        seen.sort_by_key(|s| s.0);
        let right = seen.iter().all(|(_, db)| *db >= LIKE);
        if !right || !seen.iter().map(|s| s.0).eq(from..FRAMES) {
            return Err(format!(
                "from {from}: pictures and their likeness in dB: {seen:.0?}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Clone, Copy, PartialEq)]
    enum Flaw {
        None,
        /// The pictures come in the order of their frames.
        Unordered,
        /// Those held at the end are lost.
        Forgets,
        /// Those of before a search come after it.
        Remembers,
        /// The times are those of other pictures.
        Mistakes,
        Twice,
        Narrow,
        Fails,
    }

    /// A card that knows the scenes by heart.
    struct Fake {
        flaw: Flaw,
        held: Vec<u64>,
        ready: Vec<u64>,
        next: u64,
    }

    impl DecodeFilm for Fake {
        fn give(&mut self, frame: &[u8], at: u64) -> Result<(), String> {
            assert!(!frame.is_empty());
            self.held.push(at);
            let holds = if self.flaw == Flaw::Unordered { 0 } else { 3 };
            if self.held.len() > holds {
                self.held.sort_unstable();
                self.ready.push(self.held.remove(0));
            }
            Ok(())
        }

        fn next(&mut self) -> Result<Option<u64>, String> {
            if self.ready.is_empty() {
                return Ok(None);
            }
            self.next = self.ready.remove(0);
            Ok(Some(match self.flaw {
                Flaw::Mistakes => self.next ^ EVERY,
                _ => self.next,
            }))
        }

        fn copy(&mut self, to: &mut I420) -> Result<(), String> {
            *to = scene((self.next / EVERY) as u32);
            match self.flaw {
                Flaw::Narrow => to.width -= 2,
                Flaw::Fails => return Err("lost".into()),
                _ => {}
            }
            Ok(())
        }

        fn finish(&mut self) -> Result<(), String> {
            match self.flaw {
                Flaw::Forgets => {}
                Flaw::Remembers => self.ready.extend(self.held.iter().copied()),
                Flaw::Twice => self.ready.extend(self.held.repeat(2)),
                _ => self.ready.append(&mut self.held),
            }
            Ok(())
        }

        fn clear(&mut self) -> Result<(), String> {
            if self.flaw != Flaw::Remembers {
                self.held.clear();
            }
            Ok(())
        }
    }

    fn fake(flaw: Flaw) -> (OpenFilm, Arc<AtomicU32>) {
        let opened = Arc::new(AtomicU32::new(0));
        let count = opened.clone();
        let open = move |_: &crate::hardware::Sequence| {
            count.fetch_add(1, Ordering::Relaxed);
            let fake = Fake {
                flaw,
                held: Vec::new(),
                ready: Vec::new(),
                next: 0,
            };
            Ok(Box::new(fake) as Box<dyn DecodeFilm>)
        };
        (Arc::new(open), opened)
    }

    #[test]
    fn a_card_plays_files_only_if_each_picture_comes_once_at_its_time() {
        for codec in Codec::ALL {
            for flaw in [Flaw::None, Flaw::Unordered] {
                assert_eq!(check_film(codec, &fake(flaw).0), Ok(()));
            }
        }
        for (flaw, why) in [
            (Flaw::Forgets, "from 0: pictures"),
            (Flaw::Remembers, "from 6: pictures"),
            (Flaw::Mistakes, "from 0: pictures"),
            (Flaw::Twice, "from 0: pictures"),
            (Flaw::Narrow, "another size"),
            (Flaw::Fails, "lost"),
        ] {
            let e = check_film(Codec::H264, &fake(flaw).0).unwrap_err();
            assert!(e.starts_with(why), "{e}");
        }
    }

    #[test]
    fn the_samples_start_twice() {
        for codec in Codec::ALL {
            let frames = frames(codec).unwrap();
            let starts = frames.iter().map(|(_, f)| start(codec, f).is_some());
            let expected = (0..FRAMES).map(|n| n == 0 || n == KEY_AT);
            assert!(starts.eq(expected), "{codec}");
        }
    }

    #[test]
    fn a_card_takes_even_sides_and_not_too_many_points() {
        let row = MAX_PIXELS / 2;
        for (w, h, takes) in [
            (1920, 1080, true),
            (2, row, true),
            (4, row, false),
            (1919, 1080, false),
            (1920, 1079, false),
            (1919, 1079, false),
            (u32::MAX - 1, u32::MAX - 1, false),
        ] {
            assert_eq!(fits(w, h), takes, "{w} {h}");
        }
    }

    #[test]
    fn a_film_opens_a_decoder_for_each_kind_of_video() {
        let seen = Mutex::new(Vec::new());
        let mut show = |p: &mut I420, _, at| seen.lock().unwrap().push((p.width, at));
        let (open, opened) = fake(Flaw::None);
        let count = || opened.load(Ordering::Relaxed);
        let mut film = Film::new(Codec::H264, open);
        let all = &mut |_| true;
        let frames: Vec<_> = nal::frames(Codec::H264, FILM_H264).collect();
        assert!(
            film.decode(&frames[1], 0, all, &mut show).is_err(),
            "no key frame"
        );
        assert_eq!(count(), 0);
        for at in [0, 40] {
            film.decode(&frames[0], at, all, &mut show).unwrap();
        }
        assert_eq!((count(), seen.lock().unwrap().len()), (1, 0));
        // another one: what the first held is shown before
        film.decoder.as_mut().unwrap().1.width = 640;
        assert!(
            film.decode(&frames[0], 80, all, &mut show).is_err(),
            "not its size"
        );
        film.decoder.as_mut().unwrap().1.header.clear();
        film.decoder.as_mut().unwrap().1.width = 1280;
        film.decode(&frames[0], 80, all, &mut show).unwrap();
        assert_eq!(count(), 2);
        film.clear();
        film.decode(&frames[0], 120, all, &mut show).unwrap();
        assert_eq!(count(), 2);
        film.decode(&frames[0], 160, all, &mut show).unwrap();
        film.finish(&mut |at| at != 160, &mut show).unwrap();
        let times: Vec<_> = seen.lock().unwrap().iter().map(|s| s.1).collect();
        assert_eq!(times.last(), Some(&120), "160 is of no use");
        assert!(!times.contains(&80), "forgotten by the search");
    }
}
